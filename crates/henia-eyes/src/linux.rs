//! Linux desktop apps (GTK, Qt, Electron, Tauri, Java with the bridge): AT-SPI for the tree and
//! the actions, through a small Python helper (`helpers/atspi.py`) kept running; the window
//! shot from the X11 display, or on Wayland through `grim`, `gnome-screenshot` or
//! `spectacle`. The agent's text reaches the helper only as JSON data.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use henia_protocol::{AppPlatform, AppTarget, AppTheme, UiRect};
use serde_json::{json, Value};

use crate::driver::{folder, write_once, Action, Applied, Driver, Host, Logs, Shot, View};
use crate::image::Image;
use crate::keys;
use crate::run::{on_path, run, LineHelper, Starter};
use crate::tree::{Flat, Node, Tree, Unit};
use crate::win::DesktopSpec;

const SOURCE: &str = include_str!("helpers/atspi.py");
const LIMIT: Duration = Duration::from_secs(20);

pub const NEED_ATSPI: &str = "Henia reads Linux apps through AT-SPI with Python: install python3 with GObject and the AT-SPI typelib (Debian and Ubuntu: `sudo apt install python3-gi gir1.2-atspi-2.0 at-spi2-core`; Fedora: `sudo dnf install python3-gobject at-spi2-core`; Arch: `sudo pacman -S python-gobject at-spi2-core`), and turn on accessibility for the app (GTK apps have it; Qt apps need QT_LINUX_ACCESSIBILITY_ALWAYS_ON=1, Electron apps --force-renderer-accessibility).";

/// The role of an AT-SPI role name.
pub fn role(name: &str) -> &'static str {
    match name {
        "push button" | "toggle button" | "button" => "button",
        "link" => "link",
        "text" | "entry" | "password text" | "terminal" => "textbox",
        "check box" | "check menu item" => "checkbox",
        "radio button" | "radio menu item" => "radio",
        "switch" => "switch",
        "combo box" | "spin button" => "combobox",
        "slider" | "scroll bar" => "slider",
        "page tab" => "tab",
        "page tab list" => "tablist",
        "menu" | "menu bar" | "popup menu" => "menu",
        "menu item" => "menuitem",
        "list" | "list box" => "list",
        "list item" => "listitem",
        "table" | "tree table" => "table",
        "table cell" => "cell",
        "tree" => "tree",
        "tree item" => "treeitem",
        "image" | "icon" => "image",
        "label" | "static" | "paragraph" | "caption" => "text",
        "heading" => "heading",
        "tool bar" | "status bar" => "toolbar",
        "progress bar" => "progressbar",
        "scroll pane" | "viewport" => "scroll",
        "dialog" | "alert" | "file chooser" => "dialog",
        "frame" | "window" => "window",
        _ => "group",
    }
}

/// Converts the helper's tree into the common tree; boxes from the window's corner.
pub fn convert(answer: &Value) -> Result<Tree, String> {
    let window = &answer["window"];
    let scale = window["scale"].as_f64().filter(|s| *s > 0.0).unwrap_or(1.0);
    let width = window["w"].as_f64().unwrap_or(0.0) * scale;
    let height = window["h"].as_f64().unwrap_or(0.0) * scale;
    let nodes = answer["nodes"]
        .as_array()
        .ok_or("The AT-SPI helper sent no elements.")?;
    let mut paths: Vec<Vec<u32>> = Vec::new();
    let mut counts: Vec<u32> = Vec::new();
    let mut flat = Vec::new();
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
        let at = n["role"].as_str().unwrap_or_default();
        let role = role(at);
        let flag = |k: &str| n[k].as_bool().unwrap_or(false);
        let secret = at == "password text";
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
            (Some(x), Some(y), Some(w), Some(h)) if w >= 0.0 && h >= 0.0 => Some(UiRect {
                x: x * scale,
                y: y * scale,
                width: w * scale,
                height: h * scale,
            }),
            _ => None,
        };
        let checkable = matches!(role, "checkbox" | "radio" | "switch");
        flat.push(Flat {
            parent,
            node: Node {
                role: role.into(),
                kind: at.to_string(),
                name: n["name"].as_str().unwrap_or_default().trim().to_string(),
                text: if secret {
                    String::new()
                } else {
                    n["text"].as_str().unwrap_or_default().to_string()
                },
                id: n["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                visible: flag("showing") && rect.is_some_and(|r| r.width > 0.0),
                rect,
                enabled: n["enabled"].as_bool().unwrap_or(true)
                    && n["sensitive"].as_bool().unwrap_or(true),
                focused: flag("focused"),
                selected: flag("selected"),
                checked: checkable.then(|| flag("checked")),
                clickable: actions
                    .iter()
                    .any(|a| matches!(*a, "click" | "press" | "activate" | "toggle" | "jump")),
                editable: flag("editable") && role == "textbox",
                scrollable: role == "scroll",
                secret,
                path,
                ..Default::default()
            },
        });
    }
    let mut tree = Tree::from_flat(flat, width, height, scale, Unit::Px);
    tree.source = "atspi".into();
    tree.cut = answer["cut"].as_bool().unwrap_or(false);
    Ok(tree)
}

pub fn starter(host: &Arc<dyn Host>) -> Result<Starter, String> {
    let dir = folder(host.as_ref(), "linux")?;
    let script = write_once(&dir, "atspi.py", SOURCE.as_bytes())?;
    Ok(Box::new(move || {
        let python = on_path("python3").ok_or(NEED_ATSPI)?;
        let mut cmd = tokio::process::Command::new(python);
        cmd.arg("-u").arg(&script);
        Ok((cmd, Duration::from_secs(15)))
    }))
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinuxApp {
    pub index: u32,
    pub pid: u32,
    pub name: String,
    pub windows: Vec<String>,
}

pub fn apps_of(answer: &Value) -> Vec<LinuxApp> {
    answer
        .as_array()
        .map(|a| {
            a.iter()
                .map(|x| LinuxApp {
                    index: x["index"].as_u64().unwrap_or(0) as u32,
                    pid: x["pid"].as_u64().unwrap_or(0) as u32,
                    name: x["name"].as_str().unwrap_or_default().to_string(),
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

/// The app and window a spec means.
pub fn pick(apps: &[LinuxApp], spec: &DesktopSpec) -> Option<(LinuxApp, usize, String)> {
    let process = spec.process.as_deref().map(|p| p.trim().to_lowercase());
    let title = spec.window.as_deref().map(|t| t.trim().to_lowercase());
    for app in apps {
        if let Some(p) = &process {
            let by_number = p.chars().all(|c| c.is_ascii_digit());
            if (by_number && app.pid.to_string() != *p)
                || (!by_number && app.name.to_lowercase() != *p)
            {
                continue;
            }
        }
        for (i, w) in app.windows.iter().enumerate() {
            if title
                .as_ref()
                .is_none_or(|t| w.to_lowercase().contains(t.as_str()))
            {
                return Some((app.clone(), i, w.clone()));
            }
        }
    }
    None
}

pub struct LinuxDriver {
    host: Arc<dyn Host>,
    helper: LineHelper,
    start: Starter,
    app: LinuxApp,
    window: usize,
    title: Mutex<String>,
    started: tokio::sync::Mutex<Option<tokio::process::Child>>,
    gone: AtomicBool,
}

impl LinuxDriver {
    pub async fn open(host: Arc<dyn Host>, spec: DesktopSpec) -> Result<LinuxDriver, String> {
        if !cfg!(target_os = "linux") {
            return Err("AT-SPI is read on Linux only.".into());
        }
        let start = starter(&host)?;
        let helper = LineHelper::new("AT-SPI");
        helper
            .call(host.as_ref(), &start, &json!({ "op": "hello" }), LIMIT)
            .await
            .map_err(|e| format!("{NEED_ATSPI}\n{e}"))?;
        let mut spec = spec;
        let mut started = None;
        if let Some(exe) = spec.exe.clone() {
            let mut cmd = tokio::process::Command::new(&exe);
            cmd.args(&spec.args)
                .env("QT_LINUX_ACCESSIBILITY_ALWAYS_ON", "1")
                .env("GTK_MODULES", "gail:atk-bridge")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            if let Some(dir) = &spec.cwd {
                cmd.current_dir(dir);
            }
            let child = host
                .spawn(&mut cmd, "app")
                .map_err(|e| format!("Cannot start {}: {e}", exe.display()))?;
            if spec.process.is_none() && spec.window.is_none() {
                spec.process = child.id().map(|p| p.to_string());
            }
            started = Some(child);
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
                    "No window matches. Apps AT-SPI sees: {}.",
                    list.iter()
                        .filter(|a| !a.windows.is_empty())
                        .map(|a| format!("{} ({})", a.name, a.windows.join(", ")))
                        .collect::<Vec<_>>()
                        .join("; ")
                ));
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
        };
        Ok(LinuxDriver {
            host,
            helper,
            start,
            title: Mutex::new(found.2),
            window: found.1,
            app: found.0,
            started: tokio::sync::Mutex::new(started),
            gone: AtomicBool::new(false),
        })
    }

    async fn call(&self, mut command: Value) -> Result<Value, String> {
        command["app"] = json!(self.app.index);
        command["pid"] = json!(self.app.pid);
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

    /// On Wayland the display gives no pixels to an app: a screenshot tool takes the screen
    /// and Henia cuts the window out of it.
    async fn tool_shot(&self, frame: &Value, path: &std::path::Path) -> Result<Vec<u8>, String> {
        let (x, y, w, h) = (
            frame["x"].as_i64().unwrap_or(0),
            frame["y"].as_i64().unwrap_or(0),
            frame["w"].as_i64().unwrap_or(0),
            frame["h"].as_i64().unwrap_or(0),
        );
        let file = path.to_string_lossy().to_string();
        if on_path("grim").is_some() {
            let out = run("grim", &["-g", &format!("{x},{y} {w}x{h}"), &file], LIMIT).await?;
            if out.ok {
                return std::fs::read(path).map_err(|e| e.to_string());
            }
        }
        let whole = if on_path("gnome-screenshot").is_some() {
            run("gnome-screenshot", &["-f", &file], LIMIT).await?.ok
        } else if on_path("spectacle").is_some() {
            run("spectacle", &["-b", "-n", "-f", "-o", &file], LIMIT)
                .await?
                .ok
        } else {
            false
        };
        if !whole {
            return Err("No way to take the shot here: install grim (wlroots), gnome-screenshot (GNOME) or spectacle (KDE), or run the app under X11.".into());
        }
        let screen = Image::decode(&std::fs::read(path).map_err(|e| e.to_string())?)?;
        screen.crop(x, y, w, h).encode()
    }
}

#[async_trait]
impl Driver for LinuxDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Linux,
            device: None,
            virtual_device: false,
            os: Some("Linux".into()),
            app: Some(self.title.lock().map(|t| t.clone()).unwrap_or_default())
                .filter(|t| !t.is_empty())
                .or_else(|| Some(self.app.name.clone())),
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
        Ok((format!("linux://{}", self.app.name), title))
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        let mut notes = Vec::new();
        let f = self.call(json!({ "op": "frame" })).await?;
        let scale = f["scale"].as_f64().unwrap_or(1.0);
        if view.sized {
            notes.push(
                "AT-SPI cannot resize a window: resize it yourself or with the window manager."
                    .into(),
            );
        }
        let scheme = run(
            "gsettings",
            &["get", "org.gnome.desktop.interface", "color-scheme"],
            LIMIT,
        )
        .await
        .map(|o| o.text())
        .unwrap_or_default();
        let theme = if scheme.contains("dark") {
            AppTheme::Dark
        } else {
            AppTheme::Light
        };
        if view.themed && theme != view.theme {
            notes.push("The theme stays as the desktop has it: Henia does not change the system's dark mode for one app.".into());
        }
        Ok(Applied {
            width: (f["w"].as_f64().unwrap_or(0.0) * scale) as u32,
            height: (f["h"].as_f64().unwrap_or(0.0) * scale) as u32,
            theme,
            locale: None,
            notes,
        })
    }

    async fn shot(&self) -> Result<Shot, String> {
        let dir = folder(self.host.as_ref(), "linux")?;
        let path = dir.join(format!("shot-{}.png", std::process::id()));
        tokio::time::sleep(Duration::from_millis(250)).await;
        let png = match self
            .call(json!({ "op": "shot", "path": path.display().to_string() }))
            .await
        {
            Ok(_) => std::fs::read(&path).map_err(|e| e.to_string())?,
            Err(_) => {
                let frame = self.call(json!({ "op": "frame" })).await?;
                self.tool_shot(&frame, &path).await?
            }
        };
        let _ = std::fs::remove_file(&path);
        Shot::from_png(png)
    }

    async fn tree(&self) -> Result<Tree, String> {
        convert(&self.call(json!({ "op": "tree", "max": 4000 })).await?)
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        let scale = self.call(json!({ "op": "frame" })).await?["scale"]
            .as_f64()
            .unwrap_or(1.0);
        let px = |v: f64| (v / scale).round();
        match action {
            Action::Tap { x, y, node } => {
                if let Some(node) = node.filter(|n| n.clickable) {
                    let done = self
                        .call(json!({ "op": "press", "path": node.path }))
                        .await?;
                    if done["ok"].as_bool() == Some(true) {
                        return Ok(Some("Pressed through AT-SPI.".into()));
                    }
                }
                self.call(json!({ "op": "click", "x": px(x), "y": px(y) }))
                    .await?;
                Ok(Some("Clicked with the mouse.".into()))
            }
            Action::LongPress { x, y, .. } => {
                self.call(
                    json!({ "op": "drag", "x": px(x), "y": px(y), "x2": px(x), "y2": px(y) }),
                )
                .await?;
                Ok(None)
            }
            Action::Type { text } => {
                self.call(json!({ "op": "type", "text": text })).await?;
                Ok(None)
            }
            Action::Key { key } => {
                let combo = keys::parse(&key)?;
                let mods: Vec<u32> = combo.mods.iter().map(|m| keys::x11_mod(*m)).collect();
                self.call(json!({ "op": "key", "sym": keys::x11_keysym(combo.key), "mods": mods }))
                    .await?;
                Ok(None)
            }
            Action::Scroll { x, y, delta } => {
                self.call(
                    json!({ "op": "scroll", "x": px(x), "y": px(y), "delta": delta / scale }),
                )
                .await?;
                Ok(None)
            }
            Action::Swipe { x, y, x2, y2, .. } => {
                self.call(
                    json!({ "op": "drag", "x": px(x), "y": px(y), "x2": px(x2), "y2": px(y2) }),
                )
                .await?;
                Ok(None)
            }
            Action::Back => {
                self.act(Action::Key {
                    key: "alt+left".into(),
                })
                .await
            }
            Action::Reload => self.act(Action::Key { key: "f5".into() }).await,
            Action::Home => Err("A desktop window has no home button.".into()),
            Action::Navigate { .. } => {
                Err("Only a web page opens addresses: this is a desktop window.".into())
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
            Action::Launch => Err("Call app_open again to start the program.".into()),
            Action::Stop => Err("AT-SPI cannot close a window: use the app's own Quit.".into()),
        }
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        Ok(self.call(json!({ "op": "secret" })).await?["secret"]
            .as_bool()
            .unwrap_or(false))
    }

    async fn logs(&self, _lines: usize) -> Result<Logs, String> {
        Err("AT-SPI gives no logs; a program started with app_open writes to the journal or its own files.".into())
    }

    async fn close(&self) {
        if let Some(mut child) = self.started.lock().await.take() {
            if let Some(pid) = child.id() {
                self.host.stop_tree(pid).await;
            }
            let _ = child.kill().await;
        }
        self.helper.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_atspi_tree_converts() {
        let answer: Value =
            serde_json::from_str(include_str!("../tests/fixtures/atspi-gedit.json")).unwrap();
        let tree = convert(&answer).unwrap();
        assert_eq!(tree.source, "atspi");
        assert!((tree.scale - 2.0).abs() < 1e-9);
        assert_eq!((tree.width, tree.height), (1600.0, 1200.0));
        assert_eq!(tree.nodes[0].role, "window");
        let open = tree.find("button \"Open\"").unwrap();
        assert!(tree.nodes[open].clickable);
        assert_eq!(tree.nodes[open].path, vec![0, 0]);
        assert_eq!(tree.nodes[open].rect.unwrap().width, 120.0);
        let text = tree.find("textbox").unwrap();
        assert!(tree.nodes[text].editable && tree.nodes[text].focused);
        assert_eq!(tree.nodes[text].text, "hello from gedit");
        let pw = tree.find("textbox \"Passphrase\"").unwrap();
        assert!(tree.nodes[pw].secret);
        assert_eq!(tree.nodes[pw].text, "");
        let hidden = tree.find("button \"Hidden\"").unwrap();
        assert!(!tree.nodes[hidden].visible);
        let check = tree.find("checkbox \"Spell check\"").unwrap();
        assert_eq!(tree.nodes[check].checked, Some(false));
    }
}
