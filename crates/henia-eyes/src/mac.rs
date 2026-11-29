//! macOS apps of any kind (SwiftUI, AppKit, Catalyst, and Electron or Tauri seen from
//! outside): the Accessibility API for the tree and the actions, `screencapture -l` for the
//! window shot. A small Swift helper (`helpers/ax.swift`), compiled once with `xcrun swiftc`
//! into Henia's data folder and kept running, does the calls; the agent's text reaches it
//! only as JSON data. macOS asks the user once for two permissions, both for Henia:
//! Accessibility (to read and press elements) and Screen Recording (for the shot).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use henia_protocol::{AppPlatform, AppTarget, AppTheme, UiRect};
use serde_json::{json, Value};

use crate::driver::{folder, write_once, Action, Applied, Driver, Host, Logs, Shot, View};
use crate::keys;
use crate::run::{run, LineHelper, Starter};
use crate::tree::{Flat, Node, Tree, Unit};
use crate::win::DesktopSpec;

const SOURCE: &str = include_str!("helpers/ax.swift");
const LIMIT: Duration = Duration::from_secs(20);

pub const NEED_ACCESS: &str = "macOS has not given Henia the Accessibility permission yet. Open System Settings > Privacy & Security > Accessibility, turn Henia on (add it with + if it is not listed), then try again. The window shot needs Screen Recording in the same place.";
pub const NEED_SWIFT: &str = "Henia's macOS helper is built with the Swift compiler: install Xcode or the Command Line Tools (`xcode-select --install`), then try again.";

/// The role of an AX role and subrole.
pub fn role(ax: &str, subrole: &str) -> &'static str {
    match (ax, subrole) {
        (_, "AXSecureTextField") => "textbox",
        (_, "AXSwitch") | (_, "AXToggle") => "switch",
        (_, "AXTabButton") => "tab",
        (_, "AXSearchField") => "textbox",
        ("AXButton", _)
        | ("AXMenuButton", _)
        | ("AXPopUpButton", "")
        | ("AXDisclosureTriangle", _) => "button",
        ("AXPopUpButton", _) | ("AXComboBox", _) => "combobox",
        ("AXLink", _) => "link",
        ("AXTextField", _) | ("AXTextArea", _) => "textbox",
        ("AXCheckBox", _) => "checkbox",
        ("AXRadioButton", _) => "radio",
        ("AXSlider", _) | ("AXIncrementor", _) | ("AXStepper", _) => "slider",
        ("AXTabGroup", _) => "tablist",
        ("AXMenu", _) | ("AXMenuBar", _) => "menu",
        ("AXMenuItem", _) | ("AXMenuBarItem", _) => "menuitem",
        ("AXList", _) | ("AXCollection", _) => "list",
        ("AXRow", _) => "listitem",
        ("AXTable", _) | ("AXOutline", _) | ("AXGrid", _) => "table",
        ("AXCell", _) => "cell",
        ("AXImage", _) => "image",
        ("AXStaticText", _) => "text",
        ("AXHeading", _) => "heading",
        ("AXToolbar", _) => "toolbar",
        ("AXProgressIndicator", _) | ("AXBusyIndicator", _) => "progressbar",
        ("AXScrollArea", _) => "scroll",
        ("AXWindow", "AXDialog") | ("AXSheet", _) | ("AXDrawer", _) => "dialog",
        ("AXWindow", _) => "window",
        _ => "group",
    }
}

/// Converts the helper's tree into the common tree. Boxes come in points from the window's
/// corner; `scale` (2 on a Retina screen) turns them into shot pixels.
pub fn convert(answer: &Value, scale: f64) -> Result<Tree, String> {
    let window = &answer["window"];
    let width = window["w"].as_f64().unwrap_or(0.0) * scale;
    let height = window["h"].as_f64().unwrap_or(0.0) * scale;
    let nodes = answer["nodes"]
        .as_array()
        .ok_or("The macOS helper sent no elements.")?;
    let mut paths: Vec<Vec<u32>> = Vec::with_capacity(nodes.len());
    let mut counts: Vec<u32> = Vec::with_capacity(nodes.len());
    let mut flat = Vec::with_capacity(nodes.len());
    for n in nodes {
        let parent = n["parent"].as_i64().filter(|p| *p >= 0).map(|p| p as usize);
        let path = match parent {
            Some(p) if p < paths.len() => {
                let mut path = paths[p].clone();
                path.push(counts[p]);
                counts[p] += 1;
                path
            }
            _ => Vec::new(),
        };
        paths.push(path.clone());
        counts.push(0);
        let ax = n["role"].as_str().unwrap_or_default();
        let sub = n["subrole"].as_str().unwrap_or_default();
        let role = role(ax, sub);
        let secret = sub == "AXSecureTextField";
        let actions: Vec<&str> = n["actions"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        let rect = match (
            n["x"].as_f64(),
            n["y"].as_f64(),
            n["w"].as_f64(),
            n["h"].as_f64(),
        ) {
            (Some(x), Some(y), Some(w), Some(h)) => Some(UiRect {
                x: x * scale,
                y: y * scale,
                width: w * scale,
                height: h * scale,
            }),
            _ => None,
        };
        let title = n["title"].as_str().unwrap_or_default().trim();
        let description = n["description"].as_str().unwrap_or_default().trim();
        let value = n["value"].as_str().unwrap_or_default();
        let editable = role == "textbox";
        let checked = matches!(role, "checkbox" | "switch" | "radio").then(|| value == "1");
        flat.push(Flat {
            parent,
            node: Node {
                role: role.into(),
                kind: if sub.is_empty() {
                    ax.to_string()
                } else {
                    format!("{ax} ({sub})")
                },
                name: if title.is_empty() {
                    description.to_string()
                } else {
                    title.to_string()
                },
                text: if secret || checked.is_some() {
                    String::new()
                } else {
                    value.to_string()
                },
                id: n["identifier"]
                    .as_str()
                    .filter(|s| !s.is_empty() && !s.starts_with('_'))
                    .map(str::to_string),
                visible: rect.is_some_and(|r| r.width > 0.0 && r.height > 0.0),
                rect,
                enabled: n["enabled"].as_bool().unwrap_or(true),
                focused: n["focused"].as_bool().unwrap_or(false),
                selected: n["selected"].as_bool().unwrap_or(false),
                checked,
                clickable: actions.contains(&"AXPress")
                    || matches!(
                        role,
                        "button" | "link" | "checkbox" | "radio" | "switch" | "tab"
                    ),
                editable,
                scrollable: role == "scroll",
                secret,
                path,
                ..Default::default()
            },
        });
    }
    let mut tree = Tree::from_flat(flat, width, height, scale, Unit::Pt);
    tree.source = "ax".into();
    tree.cut = answer["cut"].as_bool().unwrap_or(false);
    Ok(tree)
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Compiles the helper the first time and gives the command that starts it.
pub async fn starter(host: &Arc<dyn Host>) -> Result<Starter, String> {
    let dir = folder(host.as_ref(), "macos")?;
    let version = format!("{:016x}", hash(SOURCE));
    let source = write_once(&dir, &format!("ax-{version}.swift"), SOURCE.as_bytes())?;
    let binary = dir.join(format!("ax-{version}"));
    if !binary.is_file() {
        let out = run(
            "xcrun",
            &[
                "swiftc",
                "-O",
                "-o",
                &binary.to_string_lossy(),
                &source.to_string_lossy(),
            ],
            Duration::from_secs(300),
        )
        .await
        .map_err(|e| format!("{NEED_SWIFT} ({e})"))?;
        if !out.ok {
            return Err(format!("{NEED_SWIFT}\n{}", out.stderr.trim()));
        }
    }
    Ok(Box::new(move || {
        Ok((
            tokio::process::Command::new(&binary),
            Duration::from_secs(10),
        ))
    }))
}

/// One running app with its windows, as the helper lists them.
#[derive(Debug, Clone, PartialEq)]
pub struct MacApp {
    pub pid: u32,
    pub name: String,
    pub bundle: String,
    pub path: String,
    pub windows: Vec<String>,
}

pub fn apps_of(answer: &Value) -> Vec<MacApp> {
    answer
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| MacApp {
                    pid: x["pid"].as_u64().unwrap_or(0) as u32,
                    name: x["name"].as_str().unwrap_or_default().to_string(),
                    bundle: x["bundle"].as_str().unwrap_or_default().to_string(),
                    path: x["path"].as_str().unwrap_or_default().to_string(),
                    windows: x["windows"]
                        .as_array()
                        .map(|w| {
                            w.iter()
                                .filter_map(|t| t.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The app and window a spec means: a window title (containing, ignoring case), or an app
/// by name, bundle id or process number.
pub fn pick(apps: &[MacApp], spec: &DesktopSpec) -> Option<(u32, usize, String)> {
    let process = spec.process.as_deref().map(|p| p.trim().to_lowercase());
    let title = spec.window.as_deref().map(|t| t.trim().to_lowercase());
    for app in apps {
        if let Some(p) = &process {
            let by_number = p.chars().all(|c| c.is_ascii_digit());
            let matches = if by_number {
                app.pid.to_string() == *p
            } else {
                app.name.to_lowercase() == *p || app.bundle.to_lowercase() == *p
            };
            if !matches {
                continue;
            }
        }
        for (i, w) in app.windows.iter().enumerate() {
            if title
                .as_ref()
                .is_none_or(|t| w.to_lowercase().contains(t.as_str()))
            {
                return Some((app.pid, i, w.clone()));
            }
        }
    }
    None
}

pub struct MacDriver {
    host: Arc<dyn Host>,
    helper: LineHelper,
    start: Starter,
    pid: u32,
    window: usize,
    app: String,
    title: Mutex<String>,
    started: tokio::sync::Mutex<Option<tokio::process::Child>>,
    original: Mutex<Option<Value>>,
    gone: AtomicBool,
}

impl MacDriver {
    pub async fn open(host: Arc<dyn Host>, spec: DesktopSpec) -> Result<MacDriver, String> {
        if !cfg!(target_os = "macos") {
            return Err("The Accessibility API exists only on macOS.".into());
        }
        let start = starter(&host).await?;
        let helper = LineHelper::new("macOS Accessibility");
        let hello = helper
            .call(
                host.as_ref(),
                &start,
                &json!({ "op": "hello", "prompt": true }),
                LIMIT,
            )
            .await?;
        if hello["trusted"].as_bool() != Some(true) {
            helper.stop().await;
            return Err(NEED_ACCESS.into());
        }
        let mut started = None;
        let mut spec = spec;
        if let Some(exe) = spec.exe.clone() {
            let mut cmd = if exe.extension().is_some_and(|e| e == "app") {
                let mut c = tokio::process::Command::new("open");
                c.arg("-n").arg("-W").arg(&exe);
                if !spec.args.is_empty() {
                    c.arg("--args").args(&spec.args);
                }
                c
            } else {
                let mut c = tokio::process::Command::new(&exe);
                c.args(&spec.args);
                c
            };
            if let Some(dir) = &spec.cwd {
                cmd.current_dir(dir);
            }
            cmd.stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            started = Some(
                host.spawn(&mut cmd, "app")
                    .map_err(|e| format!("Cannot start {}: {e}", exe.display()))?,
            );
            if spec.process.is_none() && spec.window.is_none() {
                spec.process = exe.file_stem().map(|s| s.to_string_lossy().into_owned());
            }
        }
        let deadline = tokio::time::Instant::now() + spec.wait;
        let found = loop {
            let list = apps_of(
                &helper
                    .call(host.as_ref(), &start, &json!({ "op": "apps" }), LIMIT)
                    .await?,
            );
            if let Some(f) = pick(&list, &spec) {
                break f;
            }
            if started.is_none() || tokio::time::Instant::now() >= deadline {
                helper.stop().await;
                if let Some(mut c) = started.take() {
                    let _ = c.kill().await;
                }
                return Err(format!(
                    "No window matches. Apps with windows: {}.",
                    list.iter()
                        .filter(|a| !a.windows.is_empty())
                        .map(|a| format!("{} ({})", a.name, a.windows.join(", ")))
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        };
        Ok(MacDriver {
            host,
            helper,
            start,
            pid: found.0,
            window: found.1,
            app: spec.process.clone().unwrap_or_default(),
            title: Mutex::new(found.2),
            started: tokio::sync::Mutex::new(started),
            original: Mutex::new(None),
            gone: AtomicBool::new(false),
        })
    }

    async fn call(&self, mut command: Value) -> Result<Value, String> {
        command["pid"] = json!(self.pid);
        command["window"] = json!(self.window);
        let out = self
            .helper
            .call(self.host.as_ref(), &self.start, &command, LIMIT)
            .await;
        if let Err(e) = &out {
            if e.contains("The window is gone") {
                self.gone.store(true, Ordering::Relaxed);
            }
        }
        out
    }

    async fn scale(&self) -> f64 {
        self.call(json!({ "op": "frame" }))
            .await
            .ok()
            .and_then(|f| f["scale"].as_f64())
            .unwrap_or(2.0)
    }
}

#[async_trait]
impl Driver for MacDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Macos,
            device: None,
            virtual_device: false,
            os: Some("macOS".into()),
            app: Some(self.title.lock().map(|t| t.clone()).unwrap_or_default())
                .filter(|t| !t.is_empty())
                .or_else(|| Some(self.app.clone())),
            flutter: false,
        }
    }

    fn alive(&self) -> bool {
        !self.gone.load(Ordering::Relaxed)
    }

    async fn location(&self) -> Result<(String, String), String> {
        let f = self.call(json!({ "op": "frame" })).await?;
        let title = f["title"].as_str().unwrap_or_default().to_string();
        if let Ok(mut t) = self.title.lock() {
            t.clone_from(&title);
        }
        Ok((format!("macos://{}", self.app), title))
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        let mut notes = Vec::new();
        let scale = self.scale().await;
        let mut f = self.call(json!({ "op": "frame" })).await?;
        if view.sized {
            {
                let mut o = self.original.lock().map_err(|e| e.to_string())?;
                if o.is_none() {
                    *o = Some(f.clone());
                }
            }
            // The size asked is in pixels of the shot: points on the screen.
            f = self
                .call(json!({ "op": "resize", "width": f64::from(view.width) / scale, "height": f64::from(view.height) / scale }))
                .await?;
        }
        let dark = run("defaults", &["read", "-g", "AppleInterfaceStyle"], LIMIT)
            .await
            .map(|o| o.text().trim() == "Dark")
            .unwrap_or(false);
        let theme = if dark {
            AppTheme::Dark
        } else {
            AppTheme::Light
        };
        if view.themed && theme != view.theme {
            notes.push("The appearance stays as macOS has it: Henia does not change the system's dark mode for one app.".into());
        }
        if view.locale.is_some() {
            notes.push(
                "The language stays as the app has it: a Mac app reads it when it starts.".into(),
            );
        }
        Ok(Applied {
            width: (f["w"].as_f64().unwrap_or(0.0) * scale).round() as u32,
            height: (f["h"].as_f64().unwrap_or(0.0) * scale).round() as u32,
            theme,
            locale: None,
            notes,
        })
    }

    async fn shot(&self) -> Result<Shot, String> {
        let f = self.call(json!({ "op": "frame" })).await?;
        let number = f["number"].as_u64().unwrap_or(0);
        if number == 0 {
            return Err("The window is not on screen: bring it back to take a shot.".into());
        }
        let dir = folder(self.host.as_ref(), "macos")?;
        let path = dir.join(format!("shot-{}.png", std::process::id()));
        tokio::time::sleep(Duration::from_millis(250)).await;
        let out = run(
            "screencapture",
            &[
                "-l",
                &number.to_string(),
                "-o",
                "-x",
                "-t",
                "png",
                &path.to_string_lossy(),
            ],
            LIMIT,
        )
        .await?;
        let png = std::fs::read(&path).map_err(|_| {
            format!(
                "screencapture made no shot ({}). Henia needs Screen Recording: System Settings > Privacy & Security > Screen Recording.",
                out.stderr.trim()
            )
        })?;
        let _ = std::fs::remove_file(&path);
        Shot::from_png(png)
    }

    async fn tree(&self) -> Result<Tree, String> {
        let answer = self.call(json!({ "op": "tree", "max": 4000 })).await?;
        let scale = answer["window"]["scale"].as_f64().unwrap_or(2.0);
        convert(&answer, scale)
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        let scale = self.scale().await;
        let pt = |v: f64| v / scale;
        match action {
            Action::Tap { x, y, node } => {
                if let Some(node) = node.filter(|n| n.clickable) {
                    let done = self
                        .call(json!({ "op": "press", "path": node.path }))
                        .await?;
                    if done["ok"].as_bool() == Some(true) {
                        return Ok(Some("Pressed through Accessibility.".into()));
                    }
                }
                self.call(json!({ "op": "click", "x": pt(x), "y": pt(y) }))
                    .await?;
                Ok(Some("Clicked with the mouse.".into()))
            }
            Action::LongPress { x, y, ms } => {
                self.call(json!({ "op": "drag", "x": pt(x), "y": pt(y), "x2": pt(x), "y2": pt(y), "ms": ms }))
                    .await?;
                Ok(None)
            }
            Action::Type { text } => {
                self.call(json!({ "op": "type", "text": text })).await?;
                Ok(None)
            }
            Action::Key { key } => {
                let combo = keys::parse(&key)?;
                let mods: Vec<&str> = combo
                    .mods
                    .iter()
                    .map(|m| match m {
                        keys::Mod::Ctrl => "ctrl",
                        keys::Mod::Shift => "shift",
                        keys::Mod::Alt => "alt",
                        keys::Mod::Meta => "cmd",
                    })
                    .collect();
                self.call(
                    json!({ "op": "key", "code": keys::mac_keycode(combo.key), "mods": mods }),
                )
                .await?;
                Ok(None)
            }
            Action::Scroll { x, y, delta } => {
                self.call(json!({ "op": "scroll", "x": pt(x), "y": pt(y), "delta": pt(delta) }))
                    .await?;
                Ok(None)
            }
            Action::Swipe { x, y, x2, y2, ms } => {
                self.call(json!({ "op": "drag", "x": pt(x), "y": pt(y), "x2": pt(x2), "y2": pt(y2), "ms": ms }))
                    .await?;
                Ok(None)
            }
            Action::Back => {
                Err("A Mac app has no system Back: click the app's own Back button.".into())
            }
            Action::Reload => {
                self.act(Action::Key {
                    key: "cmd+r".into(),
                })
                .await
            }
            Action::Home => Err("A Mac window has no home button.".into()),
            Action::Navigate { .. } => {
                Err("Only a web page opens addresses: this is a Mac window.".into())
            }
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
            Action::Launch => Err("Call app_open again to start the app.".into()),
            Action::Stop => {
                self.call(json!({ "op": "close" })).await?;
                Ok(Some("Pressed the window's close button.".into()))
            }
        }
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        Ok(self.call(json!({ "op": "secret" })).await?["secret"]
            .as_bool()
            .unwrap_or(false))
    }

    async fn logs(&self, lines: usize) -> Result<Logs, String> {
        let out = run(
            "log",
            &[
                "show",
                "--last",
                "5m",
                "--style",
                "compact",
                "--process",
                &self.pid.to_string(),
            ],
            Duration::from_secs(60),
        )
        .await?;
        let text = out.ok_text("log show")?;
        let all: Vec<String> = text.lines().map(str::to_string).collect();
        let start = all.len().saturating_sub(lines.clamp(1, 2000));
        Ok(Logs {
            lines: all[start..].to_vec(),
            source: "log show".into(),
        })
    }

    async fn close(&self) {
        let original = self.original.lock().ok().and_then(|mut o| o.take());
        if let Some(f) = original {
            let _ = self
                .call(json!({ "op": "resize", "width": f["w"], "height": f["h"], "x": f["x"], "y": f["y"] }))
                .await;
        }
        if let Some(mut child) = self.started.lock().await.take() {
            let _ = self.call(json!({ "op": "close" })).await;
            if tokio::time::timeout(Duration::from_secs(5), child.wait())
                .await
                .is_err()
            {
                if let Some(pid) = child.id() {
                    self.host.stop_tree(pid).await;
                }
                let _ = child.kill().await;
            }
        }
        self.helper.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ax_tree_converts() {
        let answer: Value =
            serde_json::from_str(include_str!("../tests/fixtures/ax-textedit.json")).unwrap();
        let tree = convert(&answer, 2.0).unwrap();
        assert_eq!(tree.source, "ax");
        assert_eq!(tree.unit, Unit::Pt);
        assert_eq!((tree.width, tree.height), (1200.0, 800.0));
        assert_eq!(tree.nodes[0].role, "window");
        let save = tree.find("id=saveButton").unwrap();
        let n = &tree.nodes[save];
        assert!(n.clickable);
        assert_eq!(n.path, vec![0, 1]);
        assert_eq!(n.rect.unwrap().x, 40.0);
        let pw = tree.find("textbox \"Password\"").unwrap();
        assert!(tree.nodes[pw].secret);
        assert_eq!(tree.nodes[pw].text, "");
        let wrap = tree.find("checkbox \"Wrap lines\"").unwrap();
        assert_eq!(tree.nodes[wrap].checked, Some(true));
        let body = tree.find("textbox").unwrap();
        assert_eq!(tree.nodes[body].text, "Dear Ada,");
        // An identifier AppKit makes up (`_NS:12`) is not one to select by.
        assert!(tree.nodes.iter().all(|n| n.id.as_deref() != Some("_NS:12")));
    }

    #[test]
    fn an_app_window_is_picked() {
        let apps = apps_of(&json!([
            { "pid": 10, "name": "Finder", "bundle": "com.apple.finder", "windows": ["Recents"] },
            { "pid": 20, "name": "TextEdit", "bundle": "com.apple.TextEdit", "windows": ["Untitled", "Letter.rtf"] }
        ]));
        let spec = |w: Option<&str>, p: Option<&str>| DesktopSpec {
            window: w.map(str::to_string),
            process: p.map(str::to_string),
            ..Default::default()
        };
        assert_eq!(
            pick(&apps, &spec(Some("letter"), None)),
            Some((20, 1, "Letter.rtf".into()))
        );
        assert_eq!(
            pick(&apps, &spec(None, Some("com.apple.textedit"))),
            Some((20, 0, "Untitled".into()))
        );
        assert_eq!(
            pick(&apps, &spec(None, Some("10"))),
            Some((10, 0, "Recents".into()))
        );
        assert_eq!(pick(&apps, &spec(Some("nope"), None)), None);
    }
}
