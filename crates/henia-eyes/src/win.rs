//! Windows apps of any kind (WPF, WinUI, WinForms, Win32, and Electron or Tauri seen from
//! outside): UI Automation for the tree and the actions, `PrintWindow` for the shot. A small
//! C# helper (`helpers/uia.cs`), compiled once by Windows PowerShell and kept running, does
//! the calls; the agent's text reaches it only as JSON data.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use henia_protocol::{AppPlatform, AppTarget, AppTheme, UiRect};
use serde_json::{json, Value};

use crate::driver::{folder, write_once, Action, Applied, Driver, Host, Logs, Shot, View};
use crate::keys;
use crate::run::{LineHelper, Starter};
use crate::tree::{Flat, Node, Tree, Unit};

const SOURCE: &str = include_str!("helpers/uia.cs");
const LIMIT: Duration = Duration::from_secs(20);

/// The role of a UI Automation control type.
pub fn role(control: &str, editable: bool) -> &'static str {
    match control {
        "Button" | "SplitButton" => "button",
        "Hyperlink" => "link",
        "Edit" => "textbox",
        "Document" if editable => "textbox",
        "CheckBox" => "checkbox",
        "RadioButton" => "radio",
        "ComboBox" => "combobox",
        "Slider" | "Spinner" => "slider",
        "TabItem" => "tab",
        "Tab" => "tablist",
        "Menu" | "MenuBar" => "menu",
        "MenuItem" => "menuitem",
        "List" => "list",
        "ListItem" | "DataItem" => "listitem",
        "DataGrid" | "Table" | "Calendar" => "table",
        "Tree" => "tree",
        "TreeItem" => "treeitem",
        "Image" => "image",
        "Text" | "ToolTip" => "text",
        "Header" | "HeaderItem" => "heading",
        "ToolBar" | "TitleBar" | "StatusBar" | "AppBar" => "toolbar",
        "ProgressBar" => "progressbar",
        "Window" => "window",
        "Group" | "Pane" | "Custom" | "Document" | "SemanticZoom" => "group",
        _ => "other",
    }
}

/// Converts the helper's tree into the common tree. Boxes are already in window pixels;
/// `dpi` gives the scale.
pub fn convert(answer: &Value) -> Result<Tree, String> {
    let window = &answer["window"];
    let width = window["w"].as_f64().unwrap_or(0.0);
    let height = window["h"].as_f64().unwrap_or(0.0);
    let dpi = window["dpi"].as_f64().filter(|d| *d > 0.0).unwrap_or(96.0);
    let nodes = answer["nodes"]
        .as_array()
        .ok_or("The Windows helper sent no elements.")?;
    // The child index path of each node, for acting on it again.
    let mut paths: Vec<Vec<u32>> = Vec::with_capacity(nodes.len());
    let mut child_count: Vec<u32> = Vec::with_capacity(nodes.len());
    let mut flat = Vec::with_capacity(nodes.len());
    for n in nodes {
        let parent = n["parent"].as_i64().filter(|p| *p >= 0).map(|p| p as usize);
        let path = match parent {
            Some(p) if p < paths.len() => {
                let mut path = paths[p].clone();
                path.push(child_count[p]);
                child_count[p] += 1;
                path
            }
            _ => Vec::new(),
        };
        paths.push(path.clone());
        child_count.push(0);
        let flag = |k: &str| n[k].as_bool().unwrap_or(false);
        let control = n["type"].as_str().unwrap_or_default();
        let has_value = n.get("value").is_some_and(|v| !v.is_null());
        let editable =
            has_value && !flag("readonly") && matches!(control, "Edit" | "Document" | "ComboBox");
        let secret = flag("password");
        let rect = match (
            n["x"].as_f64(),
            n["y"].as_f64(),
            n["w"].as_f64(),
            n["h"].as_f64(),
        ) {
            (Some(x), Some(y), Some(w), Some(h)) => Some(UiRect {
                x,
                y,
                width: w,
                height: h,
            }),
            _ => None,
        };
        let role = role(control, editable);
        let clickable = flag("invoke")
            || flag("toggle")
            || flag("expand")
            || (flag("select") && role != "text")
            || matches!(role, "button" | "link" | "menuitem" | "tab");
        let class = n["class"].as_str().unwrap_or_default();
        let kind = if class.is_empty() {
            control.to_string()
        } else {
            format!("{control} ({class})")
        };
        let id = n["id"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_string);
        flat.push(Flat {
            parent,
            node: Node {
                role: role.into(),
                kind,
                name: n["name"].as_str().unwrap_or_default().trim().to_string(),
                text: if secret || !has_value {
                    String::new()
                } else {
                    n["value"].as_str().unwrap_or_default().to_string()
                },
                id,
                visible: !flag("offscreen") && rect.is_some_and(|r| r.width > 0.0),
                rect,
                enabled: n["enabled"].as_bool().unwrap_or(true),
                focused: flag("focused"),
                selected: flag("selected"),
                checked: n["checked"].as_bool(),
                clickable,
                editable,
                scrollable: flag("scrollable"),
                secret,
                truncated: None,
                path,
                ..Default::default()
            },
        });
    }
    let mut tree = Tree::from_flat(flat, width, height, dpi / 96.0, Unit::Px);
    tree.source = "uia".into();
    tree.cut = answer["cut"].as_bool().unwrap_or(false);
    Ok(tree)
}

/// What to open on the desktop: a window by title, a process, or a program to start.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopSpec {
    pub window: Option<String>,
    pub process: Option<String>,
    pub exe: Option<PathBuf>,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub wait: Duration,
}

/// One top-level window, as listed for the agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub hwnd: i64,
    pub title: String,
    pub pid: u32,
    pub process: String,
    pub width: i64,
    pub height: i64,
}

pub fn windows_of(answer: &Value) -> Vec<Window> {
    answer
        .as_array()
        .map(|list| {
            list.iter()
                .map(|w| Window {
                    hwnd: w["hwnd"].as_i64().unwrap_or(0),
                    title: w["title"].as_str().unwrap_or_default().to_string(),
                    pid: w["pid"].as_u64().unwrap_or(0) as u32,
                    process: w["process"].as_str().unwrap_or_default().to_string(),
                    width: w["w"].as_i64().unwrap_or(0),
                    height: w["h"].as_i64().unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The window a spec means among those listed: a title containing the text (ignoring
/// case), or a process by name (with or without `.exe`) or by number (digits only).
pub fn pick<'a>(windows: &'a [Window], spec: &DesktopSpec) -> Option<&'a Window> {
    let mut found: Vec<&Window> = windows.iter().collect();
    if let Some(p) = spec.process.as_deref().map(str::trim) {
        let by_number = !p.is_empty() && p.chars().all(|c| c.is_ascii_digit());
        let p = p.trim_end_matches(".exe").trim().to_lowercase();
        found.retain(|w| {
            if by_number {
                w.pid.to_string() == p
            } else {
                w.process.to_lowercase() == p
            }
        });
    }
    if let Some(t) = spec.window.as_deref().map(str::trim) {
        let t = t.to_lowercase();
        // An exact title wins over one that only contains the text.
        if let Some(exact) = found.iter().find(|w| w.title.to_lowercase() == t) {
            return Some(exact);
        }
        found.retain(|w| w.title.to_lowercase().contains(&t));
    }
    found.into_iter().next()
}

fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The command that starts the helper: compiles it into Henia's data folder the first time.
pub fn starter(host: &Arc<dyn Host>) -> Result<Starter, String> {
    let dir = folder(host.as_ref(), "windows")?;
    let version = format!("{:016x}", hash(SOURCE));
    write_once(&dir, &format!("uia-{version}.cs"), SOURCE.as_bytes())?;
    let script = format!(
        "$ErrorActionPreference = 'Stop'\r\n\
         $dll = Join-Path $PSScriptRoot 'uia-{version}.dll'\r\n\
         if (-not (Test-Path $dll)) {{\r\n\
           Add-Type -Path (Join-Path $PSScriptRoot 'uia-{version}.cs') -ReferencedAssemblies UIAutomationClient,UIAutomationTypes,WindowsBase,System.Drawing,System.Web.Extensions -OutputAssembly $dll -OutputType Library\r\n\
         }}\r\n\
         Add-Type -Path $dll\r\n\
         [HeniaUia]::Run()\r\n"
    );
    let ps1 = write_once(&dir, &format!("uia-{version}.ps1"), script.as_bytes())?;
    Ok(Box::new(move || {
        let mut cmd = tokio::process::Command::new("powershell.exe");
        cmd.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-File",
        ])
        .arg(&ps1);
        // The first start compiles the helper.
        Ok((cmd, Duration::from_secs(60)))
    }))
}

/// The Windows helper, shared by every Windows window Henia looks at.
pub struct Uia {
    host: Arc<dyn Host>,
    helper: LineHelper,
    start: Starter,
}

impl Uia {
    pub fn new(host: Arc<dyn Host>) -> Result<Self, String> {
        if !cfg!(windows) {
            return Err("UI Automation exists only on Windows.".into());
        }
        let start = starter(&host)?;
        Ok(Self {
            host,
            helper: LineHelper::new("UI Automation"),
            start,
        })
    }

    pub async fn call(&self, command: Value) -> Result<Value, String> {
        self.helper
            .call(self.host.as_ref(), &self.start, &command, LIMIT)
            .await
    }

    pub async fn windows(&self) -> Result<Vec<Window>, String> {
        Ok(windows_of(&self.call(json!({ "op": "windows" })).await?))
    }

    pub async fn stop(&self) {
        self.helper.stop().await;
    }
}

/// A window of a Windows app.
pub struct WindowsDriver {
    uia: Uia,
    hwnd: AtomicI64,
    title: Mutex<String>,
    process: String,
    os: Option<String>,
    /// The program Henia started, stopped on close.
    started: tokio::sync::Mutex<Option<tokio::process::Child>>,
    /// The window as it was before Henia resized it.
    original: Mutex<Option<Value>>,
    gone: AtomicBool,
    /// Henia's program opened this window: it is closed with the app.
    owned: bool,
    spec: DesktopSpec,
}

impl WindowsDriver {
    /// Finds the window, starting the program first when the spec names one.
    pub async fn open(host: Arc<dyn Host>, spec: DesktopSpec) -> Result<WindowsDriver, String> {
        let uia = Uia::new(host.clone())?;
        let mut started = None;
        // The window is Henia's own: it was not there before Henia started the program.
        let mut owned = false;
        let window = match &spec.exe {
            Some(exe) => {
                let before: Vec<i64> = uia.windows().await?.iter().map(|w| w.hwnd).collect();
                let mut cmd = tokio::process::Command::new(exe);
                cmd.args(&spec.args)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null());
                if let Some(dir) = &spec.cwd {
                    cmd.current_dir(dir);
                }
                let child = host
                    .spawn(&mut cmd, "app")
                    .map_err(|e| format!("Cannot start {}: {e}", exe.display()))?;
                let pid = child.id().unwrap_or(0);
                started = Some(child);
                let stem = exe
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let deadline = tokio::time::Instant::now() + spec.wait;
                loop {
                    let now = uia.windows().await?;
                    // Its own window, or a new window of a program by that name: some
                    // programs hand the window to a copy already running (Notepad).
                    let mine = now.iter().find(|w| w.pid == pid).or_else(|| {
                        now.iter()
                            .find(|w| !before.contains(&w.hwnd) && w.process.to_lowercase() == stem)
                    });
                    if let Some(w) = mine {
                        owned = !before.contains(&w.hwnd);
                        break w.clone();
                    }
                    // A file opened in a window that was already there (a new tab).
                    let file = spec.args.first().and_then(|a| {
                        std::path::Path::new(a)
                            .file_name()
                            .map(|f| f.to_string_lossy().to_lowercase())
                    });
                    if let Some(file) = &file {
                        if let Some(w) = now.iter().find(|w| {
                            w.process.to_lowercase() == stem
                                && w.title.to_lowercase().contains(file.as_str())
                        }) {
                            owned = !before.contains(&w.hwnd);
                            break w.clone();
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        if let Some(mut c) = started.take() {
                            host.stop_tree(pid).await;
                            let _ = c.kill().await;
                        }
                        uia.stop().await;
                        return Err(format!(
                            "{} opened no window within {} s.",
                            exe.display(),
                            spec.wait.as_secs()
                        ));
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            None => {
                let list = uia.windows().await?;
                match pick(&list, &spec) {
                    Some(w) => w.clone(),
                    None => {
                        uia.stop().await;
                        return Err(format!(
                            "No window matches {}. Windows open now: {}.",
                            describe_spec(&spec),
                            list.iter()
                                .take(15)
                                .map(|w| format!("\"{}\" ({})", w.title, w.process))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                    }
                }
            }
        };
        let system = uia.call(json!({ "op": "system" })).await.ok();
        let os = system.as_ref().map(|s| {
            let build: u32 = s["build"].as_str().unwrap_or("0").parse().unwrap_or(0);
            if build >= 22000 {
                "Windows 11".to_string()
            } else if build > 0 {
                "Windows 10".to_string()
            } else {
                "Windows".to_string()
            }
        });
        Ok(WindowsDriver {
            uia,
            hwnd: AtomicI64::new(window.hwnd),
            title: Mutex::new(window.title.clone()),
            process: window.process.clone(),
            os,
            started: tokio::sync::Mutex::new(started),
            original: Mutex::new(None),
            gone: AtomicBool::new(false),
            owned,
            spec,
        })
    }

    fn hwnd(&self) -> i64 {
        self.hwnd.load(Ordering::Relaxed)
    }

    async fn call(&self, mut command: Value) -> Result<Value, String> {
        command["hwnd"] = json!(self.hwnd());
        let answer = self.uia.call(command).await;
        if let Err(e) = &answer {
            if e.contains("The window is gone") {
                self.gone.store(true, Ordering::Relaxed);
                return Err(
                    "The window is closed. Open it again with app_open, or act launch.".into(),
                );
            }
        }
        answer
    }

    async fn theme(&self) -> AppTheme {
        match self.uia.call(json!({ "op": "system" })).await {
            Ok(s) if s["light"].as_i64() == Some(0) => AppTheme::Dark,
            _ => AppTheme::Light,
        }
    }

    async fn click_mouse(&self, x: f64, y: f64, twice: bool) -> Result<(), String> {
        self.call(
            json!({ "op": "click", "x": x.round(), "y": y.round(), "double": i32::from(twice) }),
        )
        .await
        .map(|_| ())
    }
}

fn describe_spec(spec: &DesktopSpec) -> String {
    match (&spec.window, &spec.process) {
        (Some(w), Some(p)) => format!("the title \"{w}\" of {p}"),
        (Some(w), None) => format!("the title \"{w}\""),
        (None, Some(p)) => format!("the process {p}"),
        (None, None) => "nothing".into(),
    }
}

#[async_trait]
impl Driver for WindowsDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Windows,
            device: None,
            virtual_device: false,
            os: self.os.clone(),
            app: Some(self.title.lock().map(|t| t.clone()).unwrap_or_default()),
            flutter: false,
        }
    }

    fn alive(&self) -> bool {
        !self.gone.load(Ordering::Relaxed)
    }

    async fn location(&self) -> Result<(String, String), String> {
        let frame = self.call(json!({ "op": "frame" })).await?;
        let title = frame["title"].as_str().unwrap_or_default().to_string();
        if let Ok(mut t) = self.title.lock() {
            t.clone_from(&title);
        }
        Ok((format!("window://{}", self.process), title))
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        let mut notes = Vec::new();
        let mut frame = self.call(json!({ "op": "frame" })).await?;
        if view.sized {
            let (w, h) = (frame["w"].as_u64(), frame["h"].as_u64());
            if w != Some(u64::from(view.width)) || h != Some(u64::from(view.height)) {
                {
                    let mut original = self.original.lock().map_err(|e| e.to_string())?;
                    if original.is_none() {
                        *original = Some(frame.clone());
                    }
                }
                frame = self
                    .call(json!({ "op": "resize", "width": view.width, "height": view.height }))
                    .await?;
                let (gw, gh) = (frame["w"].as_u64(), frame["h"].as_u64());
                if gw != Some(u64::from(view.width)) || gh != Some(u64::from(view.height)) {
                    notes.push(format!(
                        "The window took {}x{} instead of {}x{}: it has a minimum or maximum size, or the screen is smaller.",
                        gw.unwrap_or(0),
                        gh.unwrap_or(0),
                        view.width,
                        view.height
                    ));
                }
            }
        }
        let theme = self.theme().await;
        if view.themed && theme != view.theme {
            notes.push(
                "The theme stays as Windows has it: Henia does not change the system's dark mode for one app.".into(),
            );
        }
        if view.locale.is_some() {
            notes.push("The locale stays as the app has it: a desktop app reads it from Windows when it starts.".into());
        }
        Ok(Applied {
            width: frame["w"].as_u64().unwrap_or(0) as u32,
            height: frame["h"].as_u64().unwrap_or(0) as u32,
            theme,
            locale: None,
            notes,
        })
    }

    async fn shot(&self) -> Result<Shot, String> {
        let dir = folder(self.uia.host.as_ref(), "windows")?;
        let path = dir.join(format!("shot-{}.png", std::process::id()));
        // Let a click or a key finish drawing.
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.call(json!({ "op": "shot", "path": path.display().to_string() }))
            .await?;
        let png = std::fs::read(&path).map_err(|e| format!("The shot is missing: {e}"))?;
        let _ = std::fs::remove_file(&path);
        Shot::from_png(png)
    }

    async fn tree(&self) -> Result<Tree, String> {
        convert(&self.call(json!({ "op": "tree", "max": 4000 })).await?)
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        match action {
            Action::Tap { x, y, node } => {
                if let Some(node) = node.filter(|n| n.clickable && !n.path.is_empty()) {
                    let done = self
                        .call(json!({ "op": "invoke", "path": node.path }))
                        .await?;
                    if done["ok"].as_bool() == Some(true) {
                        return Ok(Some(format!(
                            "Clicked through UI Automation ({}).",
                            done["how"].as_str().unwrap_or("pattern")
                        )));
                    }
                }
                self.click_mouse(x, y, false).await?;
                Ok(Some("Clicked with the mouse.".into()))
            }
            Action::LongPress { x, y, ms } => {
                self.call(json!({ "op": "drag", "x": x.round(), "y": y.round(), "x2": x.round(), "y2": y.round(), "ms": ms }))
                    .await?;
                Ok(None)
            }
            Action::Type { text } => {
                self.call(json!({ "op": "type", "text": text })).await?;
                Ok(None)
            }
            Action::Key { key } => {
                let combo = keys::parse(&key)?;
                let mods: Vec<u16> = combo.mods.iter().map(|m| keys::windows_mod(*m)).collect();
                self.call(json!({ "op": "key", "vk": keys::windows_vk(combo.key), "mods": mods }))
                    .await?;
                Ok(None)
            }
            Action::Scroll { x, y, delta } => {
                let done = self
                    .call(json!({ "op": "scroll", "x": x.round(), "y": y.round(), "delta": delta }))
                    .await?;
                Ok(done["how"]
                    .as_str()
                    .map(|h| format!("Scrolled with the {h}.")))
            }
            Action::Swipe { x, y, x2, y2, ms } => {
                self.call(json!({ "op": "drag", "x": x.round(), "y": y.round(), "x2": x2.round(), "y2": y2.round(), "ms": ms }))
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
                        if let Ok(i) = tree.find(&selector) {
                            if tree.shown(i) {
                                return Ok(None);
                            }
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(format!("`{selector}` did not show within {timeout_ms} ms."));
                    }
                    tokio::time::sleep(Duration::from_millis(300)).await;
                }
            }
            Action::Launch => Err(
                "Call app_open again to start the program: a desktop window launches once.".into(),
            ),
            Action::Stop => {
                self.call(json!({ "op": "close" })).await?;
                Ok(Some("Asked the window to close.".into()))
            }
        }
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        Ok(self.call(json!({ "op": "secret" })).await?["secret"]
            .as_bool()
            .unwrap_or(false))
    }

    async fn logs(&self, _lines: usize) -> Result<Logs, String> {
        Err("A Windows window gives Henia no logs; a program started with app_open writes its output to the app's own log files.".into())
    }

    async fn close(&self) {
        // Back to the size it had.
        let original = self.original.lock().ok().and_then(|mut o| o.take());
        if let Some(frame) = original {
            if !self.gone.load(Ordering::Relaxed) {
                let _ = self
                    .call(json!({
                        "op": "restore",
                        "x": frame["x"], "y": frame["y"], "width": frame["w"], "height": frame["h"],
                        "maximized": i32::from(frame["maximized"].as_bool() == Some(true)),
                    }))
                    .await;
            }
        }
        // A window Henia's program opened is asked to close and the program is stopped. A
        // window Henia only attached to, or that was there before, stays.
        if self.spec.exe.is_some() {
            if self.owned && !self.gone.load(Ordering::Relaxed) {
                let _ = self.call(json!({ "op": "close" })).await;
            }
            if let Some(mut child) = self.started.lock().await.take() {
                if tokio::time::timeout(Duration::from_secs(5), child.wait())
                    .await
                    .is_err()
                {
                    // A window still open is asking the user something (save changes?):
                    // it stays for them. A program with no window left is stopped.
                    let asking = self.owned && self.call(json!({ "op": "frame" })).await.is_ok();
                    if !asking {
                        if let Some(pid) = child.id() {
                            self.uia.host.stop_tree(pid).await;
                        }
                        let _ = child.kill().await;
                    }
                }
            }
        }
        self.uia.stop().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_uia_tree_converts() {
        let answer: Value =
            serde_json::from_str(include_str!("../tests/fixtures/uia-notepad.json")).unwrap();
        let tree = convert(&answer).unwrap();
        assert_eq!(tree.source, "uia");
        assert_eq!(tree.unit, Unit::Px);
        assert!((tree.scale - 1.25).abs() < 1e-9);
        assert_eq!(tree.nodes[0].role, "window");
        let editor = tree.find("textbox").unwrap();
        let n = &tree.nodes[editor];
        assert!(n.editable && n.focused);
        assert_eq!(n.text, "hello");
        assert_eq!(n.path, vec![0, 0]);
        let save = tree.find("button \"Save\"").unwrap();
        assert!(tree.nodes[save].clickable);
        assert_eq!(tree.nodes[save].path, vec![1, 1]);
        let pw = tree.find("id=PasswordBox").unwrap();
        assert!(tree.nodes[pw].secret);
        assert_eq!(tree.nodes[pw].text, "", "a password is never read");
        // A numeric AutomationId is a runtime number, not a name.
        assert!(tree.nodes.iter().all(|n| n.id.as_deref() != Some("15")));
        let menu = tree.find("menuitem \"File\"").unwrap();
        assert!(tree.nodes[menu].clickable);
        let outline = tree.outline(None, 250);
        assert!(
            outline.contains("textbox [focused, value=\"hello\"] id=RichEditBox @"),
            "{outline}"
        );
        assert!(
            outline.contains("checkbox \"Word wrap\" [checked]"),
            "{outline}"
        );
    }

    fn w(title: &str, process: &str, pid: u32) -> Window {
        Window {
            hwnd: i64::from(pid),
            title: title.into(),
            pid,
            process: process.into(),
            width: 800,
            height: 600,
        }
    }

    #[test]
    fn a_window_is_picked_by_title_or_process() {
        let list = vec![
            w("Untitled - Notepad", "Notepad", 1),
            w("Notes", "Obsidian", 2),
            w("Henia", "henia", 3),
        ];
        let by = |window: Option<&str>, process: Option<&str>| {
            pick(
                &list,
                &DesktopSpec {
                    window: window.map(str::to_string),
                    process: process.map(str::to_string),
                    ..Default::default()
                },
            )
            .map(|w| w.pid)
        };
        assert_eq!(by(Some("notepad"), None), Some(1));
        assert_eq!(by(Some("Notes"), None), Some(2), "an exact title wins");
        assert_eq!(by(None, Some("henia.exe")), Some(3));
        assert_eq!(by(None, Some("2")), Some(2));
        assert_eq!(by(Some("notes"), Some("henia")), None);
    }
}
