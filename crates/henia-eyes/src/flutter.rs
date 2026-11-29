//! Flutter apps in debug mode, on any platform: the widget tree with real boxes, read
//! through the Dart VM service. The Widget Inspector extension
//! (`ext.flutter.inspector.getRootWidgetTree`) gives the widgets the project created, with
//! their text; one expression evaluated in the inspector's library gives each one's global
//! box, key and whether its text was cut. Shots and input stay with the platform driver
//! underneath (Android, iOS, Windows, macOS, Linux): Flutter is a better tree, not another
//! screen. Without the VM service, or in a release build, the platform tree is used.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use henia_protocol::{AppTarget, UiRect};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::Message;

use crate::driver::{Action, Applied, Driver, Logs, Shot, View};
use crate::tree::{Flat, Node, Tree};

const LIMIT: Duration = Duration::from_secs(20);
const INSPECTOR: &str = "package:flutter/src/widgets/widget_inspector.dart";

/// `http://127.0.0.1:1234/abc=/` (as `flutter run` prints it) → `ws://127.0.0.1:1234/abc=/ws`.
pub fn ws_url(url: &str) -> Result<String, String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("http://")
        .map(|r| ("ws://", r))
        .or_else(|| url.strip_prefix("ws://").map(|r| ("ws://", r)))
        .ok_or_else(|| {
            format!("`{url}` is not a Dart VM service address (http://127.0.0.1:PORT/TOKEN=/).")
        })?;
    let host = rest.1.split('/').next().unwrap_or_default();
    if !(host.starts_with("127.0.0.1:")
        || host.starts_with("localhost:")
        || host.starts_with("[::1]:"))
    {
        return Err("Henia connects only to a VM service on this computer.".into());
    }
    let mut path = rest.1.trim_end_matches('/').to_string();
    if !path.ends_with("/ws") {
        path.push_str("/ws");
    }
    Ok(format!("{}{path}", rest.0))
}

/// The role of a widget type.
pub fn role(widget: &str) -> &'static str {
    let w = widget.split('<').next().unwrap_or(widget);
    match w {
        "ElevatedButton"
        | "TextButton"
        | "OutlinedButton"
        | "FilledButton"
        | "IconButton"
        | "FloatingActionButton"
        | "MaterialButton"
        | "CupertinoButton"
        | "BackButton"
        | "CloseButton"
        | "PopupMenuButton"
        | "InkWell"
        | "GestureDetector"
        | "InkResponse" => "button",
        "TextField" | "TextFormField" | "CupertinoTextField" | "EditableText" => "textbox",
        "Checkbox" | "CheckboxListTile" | "CupertinoCheckbox" => "checkbox",
        "Switch" | "SwitchListTile" | "CupertinoSwitch" => "switch",
        "Radio" | "RadioListTile" => "radio",
        "Slider" | "RangeSlider" | "CupertinoSlider" => "slider",
        "DropdownButton" | "DropdownButtonFormField" | "DropdownMenu" => "combobox",
        "Tab" => "tab",
        "TabBar" => "tablist",
        "ListTile" | "CupertinoListTile" => "listitem",
        "ListView" | "GridView" | "ReorderableListView" => "list",
        "SingleChildScrollView" | "CustomScrollView" | "PageView" | "NestedScrollView" => "scroll",
        "Text" | "RichText" | "SelectableText" => "text",
        "Image" | "Icon" | "CircleAvatar" | "FlutterLogo" | "SvgPicture" => "image",
        "AppBar"
        | "SliverAppBar"
        | "BottomAppBar"
        | "NavigationBar"
        | "BottomNavigationBar"
        | "CupertinoNavigationBar" => "toolbar",
        "LinearProgressIndicator" | "CircularProgressIndicator" => "progressbar",
        "AlertDialog" | "Dialog" | "SimpleDialog" | "CupertinoAlertDialog" | "BottomSheet" => {
            "dialog"
        }
        "MenuItemButton" | "PopupMenuItem" => "menuitem",
        _ => "group",
    }
}

/// The widgets of the inspector's summary tree, parents first, with their value ids.
pub struct Widget {
    pub parent: Option<usize>,
    pub value_id: String,
    pub kind: String,
    pub text: String,
}

pub fn widgets(root: &Value) -> Vec<Widget> {
    let mut out = Vec::new();
    let mut stack = vec![(root, None)];
    while let Some((n, parent)) = stack.pop() {
        let kind = n["widgetRuntimeType"]
            .as_str()
            .or_else(|| n["description"].as_str())
            .unwrap_or_default()
            .to_string();
        let index = out.len();
        out.push(Widget {
            parent,
            value_id: n["valueId"].as_str().unwrap_or_default().to_string(),
            kind,
            text: n["textPreview"].as_str().unwrap_or_default().to_string(),
        });
        if let Some(children) = n["children"].as_array() {
            for c in children.iter().rev() {
                stack.push((c, Some(index)));
            }
        }
    }
    out
}

/// The Dart expression that measures widgets by their value ids: the device pixel ratio
/// on the first line, then for each id `left,top,width,height|key|cut` or `-`.
pub fn measure_expression(ids: &[String]) -> String {
    let list: Vec<String> = ids
        .iter()
        .map(|id| format!("'{}'", id.replace(['\\', '\''], "")))
        .collect();
    format!(
        "(() {{ final s = WidgetInspectorService.instance; final b = StringBuffer(); \
         b.write(WidgetsBinding.instance.platformDispatcher.views.first.devicePixelRatio); \
         for (final id in <String>[{}]) {{ b.write('\\n'); final o = s.toObject(id, 'henia'); \
         if (o is! Element) {{ b.write('-'); continue; }} final r = o.renderObject; \
         if (r is! RenderBox || !r.attached || !r.hasSize) {{ b.write('-'); continue; }} \
         final p = r.localToGlobal(Offset.zero); \
         b.write('${{p.dx}},${{p.dy}},${{r.size.width}},${{r.size.height}}|'); \
         final k = o.widget.key; if (k is ValueKey) b.write(k.value.toString().replaceAll('|', ' ').replaceAll('\\n', ' ')); \
         b.write('|'); if (r is RenderParagraph && (r.overflow == TextOverflow.clip || r.overflow == TextOverflow.fade) && \
         (r.didExceedMaxLines || ((!r.softWrap || r.maxLines == 1) && r.getMaxIntrinsicWidth(double.infinity) > r.size.width + 0.5))) b.write('1'); }} \
         return b.toString(); }})()",
        list.join(", ")
    )
}

/// One measured widget: its box in logical pixels, its key, whether its text was cut.
#[derive(Debug, Clone, PartialEq)]
pub struct Measure {
    pub rect: UiRect,
    pub key: Option<String>,
    pub cut: bool,
}

/// Reads what `measure_expression` returned.
pub fn parse_measures(text: &str) -> (f64, Vec<Option<Measure>>) {
    let mut lines = text.split('\n');
    let dpr = lines
        .next()
        .and_then(|l| l.trim().parse::<f64>().ok())
        .unwrap_or(1.0);
    let measures = lines
        .map(|l| {
            let mut parts = l.splitn(3, '|');
            let nums: Vec<f64> = parts
                .next()?
                .split(',')
                .filter_map(|n| n.trim().parse().ok())
                .collect();
            let [x, y, w, h] = nums[..] else { return None };
            let key = parts
                .next()
                .map(str::trim)
                .filter(|k| !k.is_empty())
                .map(str::to_string);
            let cut = parts.next().map(str::trim) == Some("1");
            Some(Measure {
                rect: UiRect {
                    x,
                    y,
                    width: w,
                    height: h,
                },
                key,
                cut,
            })
        })
        .collect();
    (dpr, measures)
}

/// Builds the tree from the summary widgets and their measures. Boxes go from logical
/// pixels to the platform shot: times `dpr`, from the Flutter view's corner `origin`.
pub fn convert(
    list: &[Widget],
    measures: &[Option<Measure>],
    dpr: f64,
    origin: (f64, f64),
    base: &Tree,
) -> Tree {
    let mut flat = vec![Flat {
        parent: None,
        node: Node {
            role: "window".into(),
            kind: "FlutterView".into(),
            rect: Some(UiRect {
                x: 0.0,
                y: 0.0,
                width: base.width,
                height: base.height,
            }),
            enabled: true,
            visible: true,
            ..Default::default()
        },
    }];
    // Widgets with no box (an InheritedWidget, a builder) pass their place to their children.
    let mut index_of: Vec<Option<usize>> = vec![None; list.len()];
    for (i, w) in list.iter().enumerate() {
        let parent = std::iter::successors(w.parent, |&p| list[p].parent)
            .find_map(|p| index_of[p])
            .unwrap_or(0);
        let Some(m) = measures.get(i).cloned().flatten() else {
            continue;
        };
        let rect = UiRect {
            x: origin.0 + m.rect.x * dpr,
            y: origin.1 + m.rect.y * dpr,
            width: m.rect.width * dpr,
            height: m.rect.height * dpr,
        };
        let role = role(&w.kind);
        index_of[i] = Some(flat.len());
        flat.push(Flat {
            parent: Some(parent),
            node: Node {
                role: role.into(),
                kind: w.kind.clone(),
                name: String::new(),
                text: w.text.clone(),
                id: m.key.clone(),
                visible: rect.width > 0.0 && rect.height > 0.0,
                rect: Some(rect),
                enabled: true,
                clickable: matches!(
                    role,
                    "button"
                        | "checkbox"
                        | "switch"
                        | "radio"
                        | "tab"
                        | "listitem"
                        | "combobox"
                        | "menuitem"
                ),
                editable: role == "textbox",
                scrollable: matches!(role, "list" | "scroll"),
                truncated: (role == "text").then_some(m.cut),
                ..Default::default()
            },
        });
    }
    let mut tree = Tree::from_flat(flat, base.width, base.height, dpr, base.unit);
    // A button is named by the text inside it.
    for i in 0..tree.nodes.len() {
        if tree.nodes[i].role == "button" && tree.nodes[i].label().is_empty() {
            let inner = tree
                .subtree(i)
                .into_iter()
                .skip(1)
                .map(|j| tree.nodes[j].text.clone())
                .find(|t| !t.trim().is_empty());
            if let Some(t) = inner {
                tree.nodes[i].name = t;
            }
        }
    }
    tree.source = "flutter".into();
    tree
}

/// A short connection to the VM service: one request at a time.
struct Rpc {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next: u64,
}

impl Rpc {
    async fn connect(url: &str) -> Result<Rpc, String> {
        let ws = ws_url(url)?;
        let (socket, _) = tokio::time::timeout(LIMIT, tokio_tungstenite::connect_async(&ws))
            .await
            .map_err(|_| "The Dart VM service did not answer.".to_string())?
            .map_err(|e| format!("Cannot reach the Dart VM service at {ws}: {e}"))?;
        Ok(Rpc { socket, next: 1 })
    }

    async fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next.to_string();
        self.next += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        self.socket
            .send(Message::Text(request.to_string().into()))
            .await
            .map_err(|e| e.to_string())?;
        let wait = async {
            while let Some(msg) = self.socket.next().await {
                let Ok(Message::Text(text)) = msg else {
                    continue;
                };
                let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
                if v["id"].as_str() == Some(id.as_str()) {
                    if let Some(e) = v.get("error") {
                        return Err(format!(
                            "{method}: {}",
                            e["message"].as_str().unwrap_or("failed")
                        ));
                    }
                    return Ok(v["result"].clone());
                }
            }
            Err("The Dart VM service closed the connection.".to_string())
        };
        tokio::time::timeout(LIMIT, wait)
            .await
            .map_err(|_| format!("{method} took too long."))?
    }
}

/// What Henia found in a debug Flutter app.
#[derive(Debug, Clone)]
pub struct Inspector {
    pub url: String,
    pub isolate: String,
    pub library: String,
    pub pid: Option<u32>,
}

/// Connects and finds the isolate with the Widget Inspector.
pub async fn inspector(url: &str) -> Result<Inspector, String> {
    let mut rpc = Rpc::connect(url).await?;
    let vm = rpc.call("getVM", json!({})).await?;
    let pid = vm["pid"].as_u64().map(|p| p as u32);
    for iso in vm["isolates"].as_array().into_iter().flatten() {
        let id = iso["id"].as_str().unwrap_or_default().to_string();
        let full = rpc.call("getIsolate", json!({ "isolateId": id })).await?;
        let has = full["extensionRPCs"].as_array().is_some_and(|a| {
            a.iter().any(|e| {
                e.as_str()
                    .is_some_and(|s| s.starts_with("ext.flutter.inspector."))
            })
        });
        if !has {
            continue;
        }
        let library = full["libraries"]
            .as_array()
            .and_then(|libs| libs.iter().find(|l| l["uri"].as_str() == Some(INSPECTOR)))
            .and_then(|l| l["id"].as_str())
            .unwrap_or_default()
            .to_string();
        return Ok(Inspector {
            url: url.to_string(),
            isolate: id,
            library,
            pid,
        });
    }
    Err("The app has no Widget Inspector: is it a debug build of a Flutter app?".into())
}

impl Inspector {
    /// The widgets the project created, measured.
    pub async fn read(&self) -> Result<(Vec<Widget>, Vec<Option<Measure>>, f64), String> {
        let mut rpc = Rpc::connect(&self.url).await?;
        let group = "henia";
        let root = match rpc
            .call(
                "ext.flutter.inspector.getRootWidgetTree",
                json!({ "isolateId": self.isolate, "groupName": group, "isSummaryTree": "true", "withPreviews": "true", "fullDetails": "false" }),
            )
            .await
        {
            Ok(v) => v["result"].clone(),
            // Older Flutter: the summary tree with previews.
            Err(_) => rpc
                .call(
                    "ext.flutter.inspector.getRootWidgetSummaryTreeWithPreviews",
                    json!({ "isolateId": self.isolate, "groupName": group }),
                )
                .await?["result"]
                .clone(),
        };
        let list = widgets(&root);
        if self.library.is_empty() {
            return Err("The inspector's library is not loaded.".into());
        }
        let ids: Vec<String> = list.iter().map(|w| w.value_id.clone()).collect();
        let result = rpc
            .call(
                "evaluate",
                json!({ "isolateId": self.isolate, "targetId": self.library, "expression": measure_expression(&ids), "disableBreakpoints": true }),
            )
            .await
            .map_err(|e| format!("The boxes of the widgets could not be read ({e}): run the app with `flutter run` in debug mode."))?;
        let mut text = result["valueAsString"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        if result["valueAsStringIsTruncated"].as_bool() == Some(true) {
            let id = result["id"].as_str().unwrap_or_default();
            let full = rpc
                .call(
                    "getObject",
                    json!({ "isolateId": self.isolate, "objectId": id, "offset": 0, "count": 10_000_000 }),
                )
                .await?;
            text = full["valueAsString"]
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
        let _ = rpc
            .call(
                "ext.flutter.inspector.disposeGroup",
                json!({ "isolateId": self.isolate, "objectGroup": group }),
            )
            .await;
        let (dpr, measures) = parse_measures(&text);
        Ok((list, measures, dpr))
    }
}

/// Where the Flutter view starts in the platform's shot: the platform element that hosts it.
pub fn view_origin(base: &Tree) -> (f64, f64) {
    base.nodes
        .iter()
        .find(|n| {
            let k = n.kind.to_lowercase();
            k.contains("flutterview")
                || k.contains("fluttersurfaceview")
                || k.contains("fluttertextureview")
        })
        .and_then(|n| n.rect)
        .map(|r| (r.x.max(0.0), r.y.max(0.0)))
        .unwrap_or((0.0, 0.0))
}

/// A platform driver whose tree comes from the Flutter inspector.
pub struct FlutterDriver {
    base: Arc<dyn Driver>,
    inspector: Inspector,
}

impl FlutterDriver {
    pub fn new(base: Arc<dyn Driver>, inspector: Inspector) -> Self {
        Self { base, inspector }
    }
}

#[async_trait]
impl Driver for FlutterDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            flutter: true,
            ..self.base.target()
        }
    }

    fn alive(&self) -> bool {
        self.base.alive()
    }

    async fn location(&self) -> Result<(String, String), String> {
        self.base.location().await
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        self.base.apply(view).await
    }

    async fn shot(&self) -> Result<Shot, String> {
        self.base.shot().await
    }

    async fn tree(&self) -> Result<Tree, String> {
        let base = self.base.tree().await?;
        match self.inspector.read().await {
            Ok((list, measures, dpr)) if !list.is_empty() => {
                Ok(convert(&list, &measures, dpr, view_origin(&base), &base))
            }
            // The platform tree, when the inspector cannot tell.
            _ => Ok(base),
        }
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        // A Flutter element has no platform path: it is tapped where it is.
        let action = match action {
            Action::Tap { x, y, .. } => Action::Tap { x, y, node: None },
            Action::WaitFor {
                selector,
                timeout_ms,
            } => {
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    if let Ok(tree) = self.tree().await {
                        if tree.find(&selector).is_ok_and(|i| tree.shown(i)) {
                            return Ok(None);
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(format!("`{selector}` did not show within {timeout_ms} ms."));
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            other => other,
        };
        self.base.act(action).await
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        self.base.focus_is_secret().await
    }

    async fn logs(&self, lines: usize) -> Result<Logs, String> {
        self.base.logs(lines).await
    }

    async fn close(&self) {
        self.base.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::Unit;

    #[test]
    fn vm_service_addresses() {
        assert_eq!(
            ws_url("http://127.0.0.1:52341/Xa1b2c3d4=/").unwrap(),
            "ws://127.0.0.1:52341/Xa1b2c3d4=/ws"
        );
        assert_eq!(
            ws_url("ws://127.0.0.1:52341/Xa1b2c3d4=/ws").unwrap(),
            "ws://127.0.0.1:52341/Xa1b2c3d4=/ws"
        );
        assert!(ws_url("http://example.com:80/x=/").is_err());
        assert!(ws_url("file:///x").is_err());
    }

    #[test]
    fn an_inspector_tree_converts_with_real_boxes() {
        let root: Value =
            serde_json::from_str(include_str!("../tests/fixtures/flutter-summary.json")).unwrap();
        let list = widgets(&root);
        assert_eq!(list.len(), 7);
        assert_eq!(list[0].kind, "MyApp");
        let expr = measure_expression(&list.iter().map(|w| w.value_id.clone()).collect::<Vec<_>>());
        assert!(expr.contains("'inspector-3'"), "{expr}");
        // As the app answered, at a device pixel ratio of 2.625.
        let (dpr, measures) =
            parse_measures(include_str!("../tests/fixtures/flutter-measures.txt"));
        assert!((dpr - 2.625).abs() < 1e-9);
        assert_eq!(measures.len(), 7);
        let base = Tree {
            width: 1080.0,
            height: 2400.0,
            unit: Unit::Dp,
            ..Default::default()
        };
        let tree = convert(&list, &measures, dpr, (0.0, 0.0), &base);
        assert_eq!(tree.source, "flutter");
        let button = tree.find("id=signIn").unwrap();
        let b = &tree.nodes[button];
        assert_eq!(b.role, "button");
        assert_eq!(b.name, "Sign in");
        assert!(b.clickable);
        assert_eq!(b.rect.unwrap().x, 24.0 * 2.625);
        assert_eq!(b.rect.unwrap().width, 120.0 * 2.625);
        let title = tree
            .find("text \"A title far too long for its box\"")
            .unwrap();
        assert_eq!(tree.nodes[title].truncated, Some(true));
        let found = crate::check::check(&tree, None, None);
        assert!(
            found
                .iter()
                .any(|f| f.rule == henia_protocol::UiRule::TextCut),
            "{found:?}"
        );
        // 36dp high: below 48dp.
        assert!(found
            .iter()
            .any(|f| f.rule == henia_protocol::UiRule::TapTarget && f.selector == "id=signIn"));
    }
}
