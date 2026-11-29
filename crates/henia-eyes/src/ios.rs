//! The iOS simulator (Swift, SwiftUI, UIKit, Flutter, React Native), on a Mac with Xcode:
//! `xcrun simctl` boots the simulator, installs and launches the app, takes the shot, sets
//! the appearance and reads the logs. The element tree and the taps, text and swipes need
//! Meta's `idb` (`brew install facebook/fb/idb-companion` and `pipx install fb-idb`):
//! without it Henia still sees the screen and says what is missing.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use henia_protocol::{AppPlatform, AppTarget, AppTheme, UiRect};
use serde_json::Value;

use crate::driver::{folder, Action, Applied, Driver, Host, Logs, Shot, View};
use crate::keys;
use crate::run::{on_path, run, Output};
use crate::tree::{Flat, Node, Tree, Unit};

const SHORT: Duration = Duration::from_secs(30);

pub const NEED_XCODE: &str = "The iOS simulator needs a Mac with Xcode: install Xcode from the App Store, open it once, and run `xcode-select --install`.";
pub const NEED_IDB: &str = "Henia sees the simulator's screen, but reading its elements and tapping need idb: `brew install facebook/fb/idb-companion` and `pipx install fb-idb` (or `pip3 install fb-idb`), then open the app again.";

/// One simulator from `simctl list devices -j`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Simulator {
    pub udid: String,
    pub name: String,
    pub state: String,
    /// `iOS 18.2`.
    pub os: String,
    pub available: bool,
}

impl Simulator {
    pub fn booted(&self) -> bool {
        self.state == "Booted"
    }
}

/// `com.apple.CoreSimulator.SimRuntime.iOS-18-2` → `iOS 18.2`.
pub fn runtime_name(key: &str) -> String {
    let tail = key.rsplit('.').next().unwrap_or(key);
    match tail.split_once('-') {
        Some((os, version)) => format!("{os} {}", version.replace('-', ".")),
        None => tail.to_string(),
    }
}

pub fn parse_simulators(json: &str) -> Result<Vec<Simulator>, String> {
    let v: Value = serde_json::from_str(json).map_err(|e| format!("simctl said: {e}"))?;
    let mut out = Vec::new();
    let Some(runtimes) = v["devices"].as_object() else {
        return Ok(out);
    };
    for (runtime, devices) in runtimes {
        let os = runtime_name(runtime);
        for d in devices.as_array().into_iter().flatten() {
            out.push(Simulator {
                udid: d["udid"].as_str().unwrap_or_default().to_string(),
                name: d["name"].as_str().unwrap_or_default().to_string(),
                state: d["state"].as_str().unwrap_or_default().to_string(),
                os: os.clone(),
                available: d["isAvailable"].as_bool().unwrap_or(true),
            });
        }
    }
    // Booted first, then by OS (newest first) and name.
    out.sort_by(|a, b| {
        b.booted()
            .cmp(&a.booted())
            .then(b.os.cmp(&a.os))
            .then(a.name.cmp(&b.name))
    });
    Ok(out)
}

/// `{{x, y}, {w, h}}` as idb gives `AXFrame`.
pub fn parse_frame(text: &str) -> Option<UiRect> {
    let nums: Vec<f64> = text
        .split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-'))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [x, y, w, h] => Some(UiRect {
            x: *x,
            y: *y,
            width: *w,
            height: *h,
        }),
        _ => None,
    }
}

/// The role of an accessibility element type as idb reports it.
pub fn role(kind: &str) -> &'static str {
    let k = kind.trim_start_matches("AX");
    match k {
        "Button" | "BackButton" => "button",
        "Link" => "link",
        "TextField" | "SecureTextField" | "TextView" | "SearchField" => "textbox",
        "Switch" | "Toggle" => "switch",
        "Slider" | "Adjustable" | "Stepper" => "slider",
        "Picker" | "PickerWheel" | "PopUpButton" => "combobox",
        "Tab" | "TabBarButton" => "tab",
        "TabBar" | "TabGroup" | "SegmentedControl" => "tablist",
        "Cell" => "listitem",
        "Table" | "CollectionView" | "List" => "list",
        "ScrollView" => "scroll",
        "Image" | "Icon" => "image",
        "StaticText" | "Text" => "text",
        "Heading" | "Header" => "heading",
        "NavigationBar" | "Toolbar" => "toolbar",
        "ProgressIndicator" | "ActivityIndicator" => "progressbar",
        "Application" | "Window" => "window",
        "Alert" | "Sheet" | "Dialog" => "dialog",
        "MenuItem" => "menuitem",
        _ => "group",
    }
}

fn idb_node(e: &Value, scale: f64) -> Node {
    let kind = e["type"]
        .as_str()
        .or_else(|| e["role"].as_str())
        .unwrap_or_default()
        .to_string();
    let rect = e
        .get("frame")
        .filter(|f| f.is_object())
        .and_then(|f| {
            Some(UiRect {
                x: f["x"].as_f64()?,
                y: f["y"].as_f64()?,
                width: f["width"].as_f64()?,
                height: f["height"].as_f64()?,
            })
        })
        .or_else(|| e["AXFrame"].as_str().and_then(parse_frame))
        .map(|r| UiRect {
            x: r.x * scale,
            y: r.y * scale,
            width: r.width * scale,
            height: r.height * scale,
        });
    let role = role(&kind);
    let secret = kind.contains("SecureTextField");
    let value = e["AXValue"].as_str().unwrap_or_default();
    let label = e["AXLabel"].as_str().unwrap_or_default().trim().to_string();
    let traits: Vec<String> = e["traits"]
        .as_array()
        .map(|t| {
            t.iter()
                .filter_map(|x| x.as_str().map(str::to_lowercase))
                .collect()
        })
        .unwrap_or_default();
    Node {
        role: role.into(),
        kind,
        name: label.clone(),
        text: if secret {
            String::new()
        } else if role == "text" && value.is_empty() {
            label
        } else {
            value.to_string()
        },
        id: e["AXUniqueId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        visible: rect.is_some_and(|r| r.width > 0.0 && r.height > 0.0),
        rect,
        enabled: e["enabled"].as_bool().unwrap_or(true),
        focused: e["focused"].as_bool().unwrap_or(false),
        selected: traits.iter().any(|t| t == "selected"),
        checked: (role == "switch").then(|| value == "1" || value.eq_ignore_ascii_case("on")),
        clickable: matches!(
            role,
            "button" | "link" | "switch" | "tab" | "listitem" | "menuitem" | "combobox"
        ) || traits.iter().any(|t| t == "button" || t == "link"),
        editable: role == "textbox",
        scrollable: role == "scroll" || role == "list",
        secret,
        ..Default::default()
    }
}

/// Converts `idb ui describe-all --json` (flat, or nested with `children`) into the common
/// tree. Frames are in points; `scale` turns them into shot pixels.
pub fn convert(json: &str, width: f64, height: f64, scale: f64) -> Result<Tree, String> {
    let v: Value = serde_json::from_str(json.trim())
        .map_err(|e| format!("idb gave something unexpected: {e}"))?;
    let list = match &v {
        Value::Array(a) => a.clone(),
        other => vec![other.clone()],
    };
    let mut flat = vec![Flat {
        parent: None,
        node: Node {
            role: "window".into(),
            kind: "screen".into(),
            rect: Some(UiRect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            }),
            enabled: true,
            visible: true,
            ..Default::default()
        },
    }];
    fn walk(e: &Value, parent: usize, scale: f64, flat: &mut Vec<Flat>) {
        let index = flat.len();
        flat.push(Flat {
            parent: Some(parent),
            node: idb_node(e, scale),
        });
        for c in e["children"].as_array().into_iter().flatten() {
            walk(c, index, scale, flat);
        }
    }
    for e in &list {
        // A flat list starts with the application: the others hang from it.
        let parent = if flat.len() > 1 && flat[1].node.role == "window" {
            1
        } else {
            0
        };
        walk(e, parent, scale, &mut flat);
    }
    let mut tree = Tree::from_flat(flat, width, height, scale, Unit::Pt);
    tree.source = "idb".into();
    Ok(tree)
}

/// What to open on the simulator.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IosSpec {
    /// A UDID or a name (`iPhone 16`); none for the booted simulator.
    pub device: Option<String>,
    pub bundle: Option<String>,
    /// A `.app` built for the simulator.
    pub app: Option<PathBuf>,
    pub wait: Duration,
}

async fn simctl(args: &[&str], limit: Duration) -> Result<Output, String> {
    let mut all = vec!["simctl"];
    all.extend_from_slice(args);
    run("xcrun", &all, limit).await
}

pub async fn simulators() -> Result<Vec<Simulator>, String> {
    if !cfg!(target_os = "macos") {
        return Err(NEED_XCODE.into());
    }
    let out = simctl(&["list", "devices", "-j"], SHORT).await?;
    parse_simulators(&out.ok_text("simctl list")?)
}

pub fn find_idb() -> Option<PathBuf> {
    on_path("idb")
}

pub struct IosDriver {
    host: Arc<dyn Host>,
    sim: Simulator,
    bundle: Mutex<Option<String>>,
    idb: Option<PathBuf>,
    booted_here: bool,
    launched: AtomicBool,
    appearance_before: Mutex<Option<String>>,
    gone: AtomicBool,
}

impl IosDriver {
    pub async fn open(host: Arc<dyn Host>, spec: IosSpec) -> Result<IosDriver, String> {
        let all = simulators().await?;
        let sim = match spec.device.as_deref().map(str::trim) {
            None | Some("") | Some("simulator") | Some("booted") => all
                .iter()
                .find(|s| s.booted())
                .cloned()
                .ok_or("No simulator is booted: give a simulator name or UDID (app_open list shows them).")?,
            Some(d) => all
                .iter()
                .filter(|s| s.available)
                .find(|s| s.udid == d || s.name.eq_ignore_ascii_case(d))
                .cloned()
                .ok_or_else(|| format!("No simulator is called `{d}`."))?,
        };
        let mut booted_here = false;
        if !sim.booted() {
            simctl(&["boot", &sim.udid], SHORT)
                .await?
                .ok_text("simctl boot")?;
            booted_here = true;
            let _ = run("open", &["-a", "Simulator"], SHORT).await;
            simctl(
                &["bootstatus", &sim.udid, "-b"],
                spec.wait.max(Duration::from_secs(60)),
            )
            .await?
            .ok_text("simctl bootstatus")?;
        }
        let driver = IosDriver {
            host,
            sim,
            bundle: Mutex::new(None),
            idb: find_idb(),
            booted_here,
            launched: AtomicBool::new(false),
            appearance_before: Mutex::new(None),
            gone: AtomicBool::new(false),
        };
        let mut bundle = spec.bundle.clone();
        if let Some(app) = &spec.app {
            simctl(
                &["install", &driver.sim.udid, &app.to_string_lossy()],
                Duration::from_secs(300),
            )
            .await?
            .ok_text("simctl install")?;
            if bundle.is_none() {
                let plist = app.join("Info.plist");
                let out = run(
                    "plutil",
                    &[
                        "-extract",
                        "CFBundleIdentifier",
                        "raw",
                        &plist.to_string_lossy(),
                    ],
                    SHORT,
                )
                .await?;
                bundle = Some(out.ok_text("Reading the bundle id")?.trim().to_string());
            }
        }
        if let Some(b) = bundle {
            *driver.bundle.lock().map_err(|e| e.to_string())? = Some(b.clone());
            simctl(&["launch", &driver.sim.udid, &b], SHORT)
                .await?
                .ok_text("simctl launch")?;
            driver.launched.store(true, Ordering::Relaxed);
        }
        Ok(driver)
    }

    fn bundle(&self) -> Option<String> {
        self.bundle.lock().ok().and_then(|b| b.clone())
    }

    async fn idb(&self, args: &[&str]) -> Result<String, String> {
        let idb = self.idb.as_ref().ok_or(NEED_IDB)?;
        let mut all: Vec<&str> = args.to_vec();
        all.extend_from_slice(&["--udid", &self.sim.udid]);
        run(&idb.to_string_lossy(), &all, SHORT)
            .await?
            .ok_text("idb")
    }

    /// Screen points to shot pixels: the shot's width over the screen's width in points.
    async fn scale(&self, shot_width: f64) -> f64 {
        let json = self
            .idb(&["ui", "describe-all", "--json"])
            .await
            .unwrap_or_default();
        let points = serde_json::from_str::<Value>(json.trim())
            .ok()
            .and_then(|v| {
                let first = match &v {
                    Value::Array(a) => a.first().cloned(),
                    other => Some(other.clone()),
                }?;
                first["frame"]["width"].as_f64().or_else(|| {
                    first["AXFrame"]
                        .as_str()
                        .and_then(parse_frame)
                        .map(|r| r.width)
                })
            })
            .unwrap_or(0.0);
        if points > 0.0 {
            shot_width / points
        } else {
            3.0
        }
    }
}

#[async_trait]
impl Driver for IosDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Ios,
            device: Some(self.sim.name.clone()),
            virtual_device: true,
            os: Some(self.sim.os.clone()),
            app: self.bundle(),
            flutter: false,
        }
    }

    fn alive(&self) -> bool {
        !self.gone.load(Ordering::Relaxed)
    }

    async fn location(&self) -> Result<(String, String), String> {
        let bundle = self.bundle().unwrap_or_default();
        Ok((
            format!("ios://{}/{bundle}", self.sim.udid),
            self.sim.name.clone(),
        ))
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        let mut notes = Vec::new();
        let current = simctl(&["ui", &self.sim.udid, "appearance"], SHORT)
            .await
            .map(|o| o.text().trim().to_string())
            .unwrap_or_default();
        let mut theme = if current == "dark" {
            AppTheme::Dark
        } else {
            AppTheme::Light
        };
        if view.themed && theme != view.theme {
            let want = if view.theme == AppTheme::Dark {
                "dark"
            } else {
                "light"
            };
            simctl(&["ui", &self.sim.udid, "appearance", want], SHORT)
                .await?
                .ok_text("simctl ui appearance")?;
            if let Ok(mut b) = self.appearance_before.lock() {
                if b.is_none() {
                    *b = Some(current.clone());
                }
            }
            theme = view.theme;
        }
        if view.sized {
            notes.push(
                "A simulator keeps its screen: for another size, open another simulator.".into(),
            );
        }
        if view.locale.is_some() {
            notes.push(
                "The simulator's language is set in its Settings app; Henia leaves it as it is."
                    .into(),
            );
        }
        let shot = self.shot().await?;
        Ok(Applied {
            width: shot.width,
            height: shot.height,
            theme,
            locale: None,
            notes,
        })
    }

    async fn shot(&self) -> Result<Shot, String> {
        let dir = folder(self.host.as_ref(), "ios")?;
        let path = dir.join(format!("shot-{}.png", std::process::id()));
        tokio::time::sleep(Duration::from_millis(300)).await;
        simctl(
            &[
                "io",
                &self.sim.udid,
                "screenshot",
                "--type=png",
                &path.to_string_lossy(),
            ],
            SHORT,
        )
        .await?
        .ok_text("simctl io screenshot")?;
        let png = std::fs::read(&path).map_err(|e| format!("The shot is missing: {e}"))?;
        let _ = std::fs::remove_file(&path);
        Shot::from_png(png)
    }

    async fn tree(&self) -> Result<Tree, String> {
        let shot = self.shot().await?;
        let scale = self.scale(f64::from(shot.width)).await;
        let json = self.idb(&["ui", "describe-all", "--json"]).await?;
        convert(&json, f64::from(shot.width), f64::from(shot.height), scale)
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        let shot_width = f64::from(self.shot().await?.width);
        let scale = self.scale(shot_width).await;
        let pt = |v: f64| format!("{:.0}", v / scale);
        match action {
            Action::Tap { x, y, .. } => {
                self.idb(&["ui", "tap", &pt(x), &pt(y)]).await?;
            }
            Action::LongPress { x, y, ms } => {
                let secs = format!("{:.2}", ms.max(600) as f64 / 1000.0);
                self.idb(&["ui", "tap", &pt(x), &pt(y), "--duration", &secs])
                    .await?;
            }
            Action::Type { text } => {
                self.idb(&["ui", "text", &text]).await?;
            }
            Action::Key { key } => {
                let combo = keys::parse(&key)?;
                if !combo.mods.is_empty() {
                    return Err(
                        "The simulator takes one key at a time, without ctrl, shift, alt or meta."
                            .into(),
                    );
                }
                self.idb(&["ui", "key", &keys::hid_usage(combo.key).to_string()])
                    .await?;
            }
            Action::Scroll { x, y, delta } => {
                self.idb(&[
                    "ui",
                    "swipe",
                    &pt(x),
                    &pt(y),
                    &pt(x),
                    &pt(y - delta),
                    "--duration",
                    "0.3",
                ])
                .await?;
            }
            Action::Swipe { x, y, x2, y2, ms } => {
                let secs = format!("{:.2}", ms.max(50) as f64 / 1000.0);
                self.idb(&[
                    "ui",
                    "swipe",
                    &pt(x),
                    &pt(y),
                    &pt(x2),
                    &pt(y2),
                    "--duration",
                    &secs,
                ])
                .await?;
            }
            Action::Home => {
                self.idb(&["ui", "button", "HOME"]).await?;
            }
            Action::Back => return Err("iOS has no back button: tap the app's own Back.".into()),
            Action::Reload => return Err("An iOS app has no reload: stop and launch it.".into()),
            Action::Navigate { url } => {
                simctl(&["openurl", &self.sim.udid, &url], SHORT)
                    .await?
                    .ok_text("simctl openurl")?;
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
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
            }
            Action::Launch => {
                let b = self
                    .bundle()
                    .ok_or("Open an app first: app_open with `bundle_id`.")?;
                simctl(&["launch", &self.sim.udid, &b], SHORT)
                    .await?
                    .ok_text("simctl launch")?;
            }
            Action::Stop => {
                let b = self.bundle().ok_or("No app is open.")?;
                simctl(&["terminate", &self.sim.udid, &b], SHORT)
                    .await?
                    .ok_text("simctl terminate")?;
            }
        }
        Ok(None)
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        match self.tree().await {
            Ok(tree) => Ok(tree.nodes.iter().any(|n| n.focused && n.secret)),
            // Without idb nothing can be typed anyway.
            Err(_) => Ok(false),
        }
    }

    async fn logs(&self, lines: usize) -> Result<Logs, String> {
        let bundle = self
            .bundle()
            .ok_or("Open an app first: logs are per app.")?;
        // The process is named after the app's executable, the bundle id's last part
        // most of the time.
        let process = bundle
            .rsplit('.')
            .next()
            .unwrap_or(&bundle)
            .replace('"', "");
        let predicate = format!("process == \"{process}\"");
        let out = simctl(
            &[
                "spawn",
                &self.sim.udid,
                "log",
                "show",
                "--last",
                "5m",
                "--style",
                "compact",
                "--predicate",
                &predicate,
            ],
            Duration::from_secs(60),
        )
        .await?;
        let text = out.ok_text("log show")?;
        let all: Vec<String> = text.lines().map(str::to_string).collect();
        let start = all.len().saturating_sub(lines.clamp(1, 2000));
        Ok(Logs {
            lines: all[start..].to_vec(),
            source: "simctl log".into(),
        })
    }

    async fn close(&self) {
        let before = self
            .appearance_before
            .lock()
            .ok()
            .and_then(|mut b| b.take());
        if let Some(mode) = before.filter(|m| m == "light" || m == "dark") {
            let _ = simctl(&["ui", &self.sim.udid, "appearance", &mode], SHORT).await;
        }
        if self.launched.swap(false, Ordering::Relaxed) {
            if let Some(b) = self.bundle() {
                let _ = simctl(&["terminate", &self.sim.udid, &b], SHORT).await;
            }
        }
        if self.booted_here {
            let _ = simctl(&["shutdown", &self.sim.udid], SHORT).await;
        }
        self.gone.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simctl_lists_simulators() {
        let sims = parse_simulators(include_str!("../tests/fixtures/simctl-devices.json")).unwrap();
        assert_eq!(sims[0].name, "iPhone 16");
        assert!(sims[0].booted());
        assert_eq!(sims[0].os, "iOS 18.2");
        assert!(sims
            .iter()
            .any(|s| s.name == "iPad Air 11-inch (M2)" && s.os == "iOS 17.5"));
        assert_eq!(
            runtime_name("com.apple.CoreSimulator.SimRuntime.watchOS-11-0"),
            "watchOS 11.0"
        );
    }

    #[test]
    fn an_idb_tree_converts() {
        let json = include_str!("../tests/fixtures/idb-describe-all.json");
        // 393 points wide, shot at 1179 pixels: 3x.
        let tree = convert(json, 1179.0, 2556.0, 3.0).unwrap();
        assert_eq!(tree.source, "idb");
        assert_eq!(tree.unit, Unit::Pt);
        let app = 1;
        assert_eq!(tree.nodes[app].role, "window");
        let sign_in = tree.find("id=signInButton").unwrap();
        let n = &tree.nodes[sign_in];
        assert_eq!(n.role, "button");
        assert!(n.clickable);
        assert_eq!(n.parent, Some(app));
        assert_eq!(n.rect.unwrap().x, 60.0);
        assert_eq!(n.rect.unwrap().width, 819.0);
        let pw = tree.find("textbox \"Password\"").unwrap();
        assert!(tree.nodes[pw].secret);
        assert_eq!(tree.nodes[pw].text, "");
        let title = tree.find("text \"Welcome back\"").unwrap();
        assert_eq!(tree.nodes[title].text, "Welcome back");
        let toggle = tree.find("switch").unwrap();
        assert_eq!(tree.nodes[toggle].checked, Some(true));
        // 12pt high: a small target on iOS.
        let found = crate::check::check(&tree, None, None);
        assert!(
            found
                .iter()
                .any(|f| f.rule == henia_protocol::UiRule::TapTarget && f.selector == "id=forgot"),
            "{found:?}"
        );
    }
}
