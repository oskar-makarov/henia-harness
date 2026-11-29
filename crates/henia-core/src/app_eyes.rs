//! App eyes: the agent looks at the app it builds as it really runs, whatever runs it, through
//! one driver interface (`henia_eyes::Driver`). This file holds the web driver and the open
//! app. A web app opens in a headless Chrome or Edge of its own (not the user's embedded
//! browser, whose size and theme stay as the user left them); a desktop app built with web
//! tech (Tauri on WebView2, Electron) is started with a DevTools port Henia picks, or
//! attached on one. Henia sets the window size, the color scheme and the locale, takes shots,
//! gives the model an outline of the elements, acts on the page, and measures the layout
//! with the rules of `ui_check.js`. Native apps (Android, iOS, macOS, Windows, Linux,
//! Flutter) come from `henia-eyes` behind the same trait. Every process Henia starts is
//! stopped when the app is closed, when another one is opened and when Henia exits.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use henia_eyes::driver::{Action, Applied, Driver, Host, Located, Shot};
use henia_eyes::tree::{Flat, Node, Tree, Unit};
use henia_protocol::{
    AppPlatform, AppTarget, AppTheme, ToolResult, UiFinding, UiRect, UiSeverity, UiShot,
};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::AsyncReadExt;

use crate::browser::{self, Cdp};
use crate::lock;

pub use henia_eyes::check::{merge, Raw};

const CHECK: &str = include_str!("ui_check.js");
const OUTLINE: &str = include_str!("app_outline.js");
/// Waits for fonts and for animations that end (a spinner never does), then two frames.
const SETTLE: &str = "(async () => { try { await document.fonts.ready; } catch (_) {} \
    const ending = document.getAnimations().filter((a) => { const t = a.effect && a.effect.getComputedTiming(); return a.playState === 'running' && t && isFinite(t.endTime); }); \
    await Promise.race([Promise.all(ending.map((a) => a.finished.catch(() => {}))), new Promise((r) => setTimeout(r, 2000))]); \
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))); return true; })()";
/// The program of an app keeps at most this much of its output, for a failed start.
const OUTPUT_TAIL: usize = 4000;

/// The sizes the owner checks on, by name.
pub const PRESETS: [(&str, u32, u32); 4] = [
    ("1920x1080", 1920, 1080),
    ("1440x900", 1440, 900),
    ("1100x720", 1100, 720),
    ("phone", 390, 844),
];

/// How the app is shown: window size, color scheme and locale.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    pub width: u32,
    pub height: u32,
    pub theme: AppTheme,
    pub locale: Option<String>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            width: 1440,
            height: 900,
            theme: AppTheme::Light,
            locale: None,
        }
    }
}

impl View {
    fn phone(&self) -> bool {
        self.width <= 480
    }
}

/// `1920x1080`, `1440x900`, `1100x720`, `phone`, or any `WIDTHxHEIGHT` from 200 to 4000.
pub fn parse_size(text: &str) -> Result<(u32, u32), String> {
    let text: String = text
        .to_ascii_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if c == '×' || c == '*' { 'x' } else { c })
        .collect();
    if let Some((_, w, h)) = PRESETS.iter().find(|(name, ..)| *name == text) {
        return Ok((*w, *h));
    }
    let bad = || {
        format!("`{text}` is not a size: use 1920x1080, 1440x900, 1100x720, phone or WIDTHxHEIGHT.")
    };
    let (w, h) = text.split_once('x').ok_or_else(bad)?;
    let (w, h) = (
        w.parse::<u32>().map_err(|_| bad())?,
        h.parse::<u32>().map_err(|_| bad())?,
    );
    if !(200..=4000).contains(&w) || !(200..=4000).contains(&h) {
        return Err(format!(
            "{w}x{h} is out of range: each side from 200 to 4000."
        ));
    }
    Ok((w, h))
}

pub fn parse_theme(text: &str) -> Result<AppTheme, String> {
    match text.trim().to_ascii_lowercase().as_str() {
        "light" => Ok(AppTheme::Light),
        "dark" => Ok(AppTheme::Dark),
        other => Err(format!("`{other}` is not a theme: use light or dark.")),
    }
}

fn theme_name(theme: AppTheme) -> &'static str {
    match theme {
        AppTheme::Light => "light",
        AppTheme::Dark => "dark",
    }
}

/// `Pixel 6 emulator, Android 16, com.example.app`: what the model reads of a native target.
pub fn target_text(t: &AppTarget) -> String {
    let platform = match t.platform {
        AppPlatform::Web => "Web",
        AppPlatform::Android => "Android",
        AppPlatform::Ios => "iOS",
        AppPlatform::Macos => "macOS",
        AppPlatform::Windows => "Windows",
        AppPlatform::Linux => "Linux",
    };
    let mut parts = Vec::new();
    if let Some(d) = &t.device {
        let kind = match (t.virtual_device, t.platform) {
            (true, AppPlatform::Ios) => " simulator",
            (true, _) => " emulator",
            _ => "",
        };
        parts.push(format!("{d}{kind}"));
    }
    parts.push(t.os.clone().unwrap_or_else(|| platform.to_string()));
    if let Some(app) = &t.app {
        parts.push(app.clone());
    }
    if t.flutter {
        parts.push("Flutter inspector".into());
    }
    parts.join(", ")
}

/// What the model reads for an app view or a layout check.
pub fn model_text(result: &ToolResult) -> String {
    match result {
        ToolResult::AppView {
            url,
            title,
            frame_path,
            width,
            height,
            theme,
            locale,
            click,
            outline,
            target,
        } => {
            let mut out = format!("App: {title}\n{url}\n");
            if let Some(t) = target {
                out.push_str(&format!("On {}.\n", target_text(t)));
            }
            out.push_str(&format!(
                "Shown at {width}x{height}, {} theme",
                theme_name(*theme)
            ));
            if let Some(locale) = locale {
                out.push_str(&format!(", locale {locale}"));
            }
            out.push('.');
            if let Some(point) = click {
                out.push_str(&format!("\nClicked at {:.0},{:.0}.", point.x, point.y));
            }
            if let Some(path) = frame_path {
                out.push_str(&format!("\nA shot of the app is at {path}."));
            }
            out.push_str("\n\nOutline (role \"name\" selector @x,y widthxheight):\n");
            out.push_str(outline);
            out
        }
        ToolResult::UiCheck {
            url,
            shots,
            findings,
            target,
        } => {
            let mut out = format!("Layout check of {url}: ");
            if let Some(t) = target {
                out = format!("Layout check of {url} on {}: ", target_text(t));
            }
            out.push_str(&match findings.len() {
                0 => "no problems found.".to_string(),
                1 => "1 problem.".to_string(),
                n => format!("{n} problems."),
            });
            for (i, shot) in shots.iter().enumerate() {
                out.push_str(&format!(
                    "\nShot {}: {}x{} {}",
                    i + 1,
                    shot.width,
                    shot.height,
                    theme_name(shot.theme)
                ));
                if let Some(path) = &shot.frame_path {
                    out.push_str(&format!(", {path}"));
                }
            }
            for f in findings {
                let shots: Vec<String> = f.shots.iter().map(|s| (s + 1).to_string()).collect();
                let Some(rect) = f.rects.first() else {
                    continue;
                };
                out.push_str(&format!(
                    "\n- [{}] {} `{}` @{:.0},{:.0} {:.0}x{:.0} (shot {}): {}",
                    match f.severity {
                        UiSeverity::Error => "error",
                        UiSeverity::Warning => "warning",
                    },
                    serde_json::to_value(f.rule)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default(),
                    f.selector,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    shots.join(","),
                    f.reason
                ));
            }
            out
        }
        _ => String::new(),
    }
}

/// A port nothing listens on now.
fn free_port() -> Result<u16, String> {
    let socket = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    socket
        .local_addr()
        .map(|a| a.port())
        .map_err(|e| e.to_string())
}

/// Keeps the end of a program's output.
fn collect(
    stream: Option<impl tokio::io::AsyncRead + Unpin + Send + 'static>,
    tail: Arc<Mutex<String>>,
) {
    let Some(mut stream) = stream else { return };
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while let Ok(n) = stream.read(&mut buf).await {
            if n == 0 {
                break;
            }
            let mut tail = lock(&tail);
            tail.push_str(&String::from_utf8_lossy(&buf[..n]));
            if tail.len() > OUTPUT_TAIL * 2 {
                let mut cut = tail.len() - OUTPUT_TAIL;
                while !tail.is_char_boundary(cut) {
                    cut += 1;
                }
                *tail = tail[cut..].to_string();
            }
        }
    });
}

/// What runs the page.
pub enum Target {
    /// A web address in Henia's own headless browser.
    Url,
    /// A program Henia started with a DevTools port.
    App { command: String },
    /// An app that already listens on a DevTools port.
    Port(u16),
}

/// How a desktop app takes its DevTools port.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Runtime {
    /// Tauri and other WebView2 apps: an environment variable the WebView2 loader reads.
    WebView2,
    /// Electron: a switch on its command line.
    Electron,
}

/// The web driver: a page over the DevTools protocol.
pub struct WebDriver {
    cdp: Arc<Cdp>,
    target: Target,
    /// The headless browser and the argument that finds all its processes.
    browser: tokio::sync::Mutex<Option<(tokio::process::Child, String)>>,
    /// The app program and the environment marker of everything it started.
    app: tokio::sync::Mutex<Option<(tokio::process::Child, String)>>,
    /// The view the page was last set to.
    applied: Mutex<Option<View>>,
    /// The script that gives each new page the locale's `navigator.language`.
    locale_script: Mutex<Option<String>>,
}

impl WebDriver {
    fn new(
        cdp: Arc<Cdp>,
        target: Target,
        browser: Option<(tokio::process::Child, String)>,
        app: Option<(tokio::process::Child, String)>,
    ) -> Self {
        Self {
            cdp,
            target,
            browser: tokio::sync::Mutex::new(browser),
            app: tokio::sync::Mutex::new(app),
            applied: Mutex::new(None),
            locale_script: Mutex::new(None),
        }
    }

    async fn stop_parts(
        browser: Option<(tokio::process::Child, String)>,
        app: Option<(tokio::process::Child, String)>,
    ) {
        if let Some((mut child, profile_arg)) = browser {
            browser::stop_profile(&profile_arg).await;
            let _ = child.kill().await;
        }
        if let Some((mut child, marker)) = app {
            if let Some(pid) = child.id() {
                crate::tools::shell::kill_tree(pid).await;
                crate::process::unregister(pid);
            }
            let _ = child.kill().await;
            // A program whose parent ended is no longer in the tree: found by its marker.
            let _ =
                tokio::task::spawn_blocking(move || crate::process::stop_with_env(&marker)).await;
        }
    }

    /// Sets the page to a view. A new locale reloads the page: most apps read the language
    /// once, when they start.
    async fn set(&self, view: &View) -> Result<(), String> {
        let cdp = &self.cdp;
        let before = lock(&self.applied).clone();
        let old_script = lock(&self.locale_script).clone();
        if before.as_ref() == Some(view) {
            return Ok(());
        }
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            json!({ "width": view.width, "height": view.height, "deviceScaleFactor": 1, "mobile": view.phone() }),
        )
        .await?;
        let _ = cdp
            .call(
                "Emulation.setTouchEmulationEnabled",
                json!({ "enabled": view.phone() }),
            )
            .await;
        cdp.call(
            "Emulation.setEmulatedMedia",
            json!({ "features": [{ "name": "prefers-color-scheme", "value": theme_name(view.theme) }] }),
        )
        .await?;
        let locale_changed = before.as_ref().map(|b| &b.locale) != Some(&view.locale)
            && !(before.is_none() && view.locale.is_none());
        let mut new_script = old_script.clone();
        if locale_changed {
            let locale = view.locale.clone().unwrap_or_default();
            // One override at a time: the old one goes first, and an empty one clears it.
            cdp.call("Emulation.setLocaleOverride", json!({}))
                .await
                .map_err(|e| format!("Cannot reset the locale: {e}"))?;
            if !locale.is_empty() {
                cdp.call("Emulation.setLocaleOverride", json!({ "locale": locale }))
                    .await
                    .map_err(|e| format!("Cannot set the locale {locale}: {e}"))?;
            }
            // navigator.language and the Accept-Language header follow the user agent.
            if let Ok(version) = cdp.call("Browser.getVersion", json!({})).await {
                let agent = version["userAgent"].as_str().unwrap_or_default();
                let _ = cdp
                    .call(
                        "Emulation.setUserAgentOverride",
                        json!({ "userAgent": agent, "acceptLanguage": locale }),
                    )
                    .await;
            }
            if let Some(old) = &old_script {
                let _ = cdp
                    .call(
                        "Page.removeScriptToEvaluateOnNewDocument",
                        json!({ "identifier": old }),
                    )
                    .await;
            }
            new_script = None;
            if let Some(locale) = &view.locale {
                let tag = serde_json::to_string(locale).unwrap_or_default();
                let source = format!(
                    "Object.defineProperty(navigator, 'language', {{ get: () => {tag}, configurable: true }}); Object.defineProperty(navigator, 'languages', {{ get: () => [{tag}], configurable: true }});"
                );
                new_script = cdp
                    .call(
                        "Page.addScriptToEvaluateOnNewDocument",
                        json!({ "source": source }),
                    )
                    .await
                    .ok()
                    .and_then(|r| r["identifier"].as_str().map(str::to_string));
            }
            if before.is_some() || view.locale.is_some() {
                let _ = cdp.call("Page.reload", json!({})).await;
                browser::Browser::wait_loaded(cdp).await;
            }
        }
        *lock(&self.locale_script) = new_script;
        *lock(&self.applied) = Some(view.clone());
        Ok(())
    }

    async fn settle(&self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.cdp.eval(SETTLE)).await;
    }

    pub async fn script(&self, expression: &str) -> Result<Value, String> {
        self.cdp.eval(expression).await
    }

    async fn navigate(&self, url: &str) -> Result<(), String> {
        let result = self
            .cdp
            .call("Page.navigate", json!({ "url": url }))
            .await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(format!("Cannot open {url}: {error}"));
        }
        browser::Browser::wait_loaded(&self.cdp).await;
        Ok(())
    }

    fn web_view(view: &henia_eyes::View) -> View {
        View {
            width: view.width,
            height: view.height,
            theme: view.theme,
            locale: view.locale.clone(),
        }
    }
}

#[derive(Deserialize)]
struct Checked {
    findings: Vec<Raw>,
}

#[async_trait]
impl Driver for WebDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Web,
            device: None,
            virtual_device: false,
            os: None,
            app: match &self.target {
                Target::App { command } => Some(command.clone()),
                Target::Port(port) => Some(format!("DevTools port {port}")),
                Target::Url => None,
            },
            flutter: false,
        }
    }

    fn is_web(&self) -> bool {
        matches!(self.target, Target::Url)
    }

    fn alive(&self) -> bool {
        !self.cdp.closed.load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn location(&self) -> Result<(String, String), String> {
        let info = self.cdp.eval("[location.href, document.title]").await?;
        Ok((
            info[0].as_str().unwrap_or_default().to_string(),
            info[1].as_str().unwrap_or_default().to_string(),
        ))
    }

    async fn apply(&self, view: &henia_eyes::View) -> Result<Applied, String> {
        let web = Self::web_view(view);
        self.set(&web).await?;
        Ok(Applied {
            width: web.width,
            height: web.height,
            theme: web.theme,
            locale: web.locale,
            notes: Vec::new(),
        })
    }

    async fn shot(&self) -> Result<Shot, String> {
        self.settle().await;
        let shot = self
            .cdp
            .call("Page.captureScreenshot", json!({ "format": "png" }))
            .await?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(shot["data"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let view = lock(&self.applied).clone().unwrap_or_default();
        Ok(henia_eyes::image::png_size(&png)
            .map(|(width, height)| Shot {
                png: png.clone(),
                width,
                height,
            })
            .unwrap_or(Shot {
                png,
                width: view.width,
                height: view.height,
            }))
    }

    /// The elements of the outline as a tree; their `id` is the CSS selector.
    async fn tree(&self) -> Result<Tree, String> {
        let opts = json!({ "limit": 2000, "json": true });
        let answer = self.cdp.eval(&format!("({OUTLINE})({opts})")).await?;
        let view = lock(&self.applied).clone().unwrap_or_default();
        let items = answer["items"].as_array().cloned().unwrap_or_default();
        let mut flat = vec![Flat {
            parent: None,
            node: Node {
                role: "window".into(),
                kind: "page".into(),
                rect: Some(UiRect {
                    x: 0.0,
                    y: 0.0,
                    width: f64::from(view.width),
                    height: f64::from(view.height),
                }),
                enabled: true,
                visible: true,
                ..Default::default()
            },
        }];
        // The nearest item above at a smaller depth is the parent.
        let mut stack: Vec<(i64, usize)> = Vec::new();
        for item in items {
            let depth = item["depth"].as_i64().unwrap_or(0);
            while stack.last().is_some_and(|(d, _)| *d >= depth) {
                stack.pop();
            }
            let parent = stack.last().map(|(_, i)| *i).unwrap_or(0);
            let index = flat.len();
            let field = item["field"].as_bool().unwrap_or(false);
            flat.push(Flat {
                parent: Some(parent),
                node: Node {
                    role: item["role"].as_str().unwrap_or("text").to_string(),
                    kind: "html".into(),
                    name: item["name"].as_str().unwrap_or_default().to_string(),
                    text: if field {
                        item["value"].as_str().unwrap_or_default().to_string()
                    } else {
                        item["text"].as_str().unwrap_or_default().to_string()
                    },
                    id: item["selector"].as_str().map(str::to_string),
                    rect: Some(UiRect {
                        x: item["x"].as_f64().unwrap_or(0.0),
                        y: item["y"].as_f64().unwrap_or(0.0),
                        width: item["w"].as_f64().unwrap_or(0.0),
                        height: item["h"].as_f64().unwrap_or(0.0),
                    }),
                    enabled: !item["disabled"].as_bool().unwrap_or(false),
                    visible: true,
                    focused: item["focused"].as_bool().unwrap_or(false),
                    selected: item["selected"].as_bool().unwrap_or(false),
                    checked: item["checked"].as_bool(),
                    clickable: item["clickable"].as_bool().unwrap_or(false),
                    editable: field,
                    secret: item["secret"].as_bool().unwrap_or(false),
                    ..Default::default()
                },
            });
            stack.push((depth, index));
        }
        let mut tree = Tree::from_flat(
            flat,
            f64::from(view.width),
            f64::from(view.height),
            1.0,
            Unit::Px,
        );
        tree.source = "dom".into();
        tree.cut = answer["more"].as_u64().unwrap_or(0) > 0;
        Ok(tree)
    }

    async fn outline(&self, selector: Option<&str>) -> Result<String, String> {
        let opts = json!({ "selector": selector, "limit": 250 });
        let text = self.cdp.eval(&format!("({OUTLINE})({opts})")).await?;
        Ok(text.as_str().unwrap_or_default().to_string())
    }

    async fn check(&self, selector: Option<&str>, _shot: &Shot) -> Result<Vec<Raw>, String> {
        self.settle().await;
        let opts = json!({ "selector": selector });
        let value = self.cdp.eval(&format!("({CHECK})({opts})")).await?;
        serde_json::from_value::<Checked>(value)
            .map(|c| c.findings)
            .map_err(|e| format!("The layout check returned something unexpected: {e}"))
    }

    /// The middle of the first element `selector` finds, scrolled into the window.
    async fn locate(&self, selector: &str) -> Result<Located, String> {
        let expression = format!(
            "(() => {{ const e = document.querySelector({}); if (!e) return null; e.scrollIntoView({{block: 'center', inline: 'center'}}); const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()",
            serde_json::to_string(selector).unwrap_or_default()
        );
        let point = self.cdp.eval(&expression).await?;
        match (point[0].as_f64(), point[1].as_f64()) {
            (Some(x), Some(y)) => Ok(Located { x, y, node: None }),
            _ => Err(format!("Nothing on the page matches `{selector}`.")),
        }
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        let cdp = &self.cdp;
        match action {
            Action::Tap { x, y, .. } => {
                for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
                    cdp.call(
                        "Input.dispatchMouseEvent",
                        json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
                    )
                    .await?;
                }
                browser::Browser::wait_loaded(cdp).await;
            }
            Action::Type { text } => {
                cdp.call("Input.insertText", json!({ "text": text }))
                    .await?;
            }
            Action::Key { key } => {
                let (code, text) = browser::key_code(&key).ok_or_else(|| {
                    format!(
                        "Unknown key `{key}`: use Enter, Tab, Backspace, Escape, Delete or an arrow key."
                    )
                })?;
                for kind in ["keyDown", "keyUp"] {
                    cdp.call(
                        "Input.dispatchKeyEvent",
                        json!({ "type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code, "text": if kind == "keyDown" { text } else { "" } }),
                    )
                    .await?;
                }
                browser::Browser::wait_loaded(cdp).await;
            }
            Action::Scroll { x, y, delta } => {
                cdp.call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": delta }),
                )
                .await?;
            }
            Action::Navigate { url } => self.navigate(&url).await?,
            Action::WaitFor {
                selector,
                timeout_ms,
            } => {
                let expression = format!(
                    "(() => {{ const e = document.querySelector({}); return !!e && (!e.checkVisibility || e.checkVisibility()); }})()",
                    serde_json::to_string(&selector).unwrap_or_default()
                );
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    if cdp.eval(&expression).await?.as_bool() == Some(true) {
                        break;
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(format!("`{selector}` did not show within {timeout_ms} ms."));
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Action::Back => {
                cdp.eval("history.back()").await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Action::Reload => {
                cdp.eval("location.reload()").await?;
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            Action::LongPress { .. }
            | Action::Swipe { .. }
            | Action::Home
            | Action::Launch
            | Action::Stop => {
                return Err("A web page has no such action: use click, scroll or navigate.".into())
            }
        }
        Ok(None)
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        browser::focus_is_secret(&self.cdp).await
    }

    async fn close(&self) {
        let browser = self.browser.lock().await.take();
        let app = self.app.lock().await.take();
        Self::stop_parts(browser, app).await;
    }
}

/// What is open: a web page (whose driver offers more, like scripts) or a native app.
#[derive(Clone)]
enum Current {
    Web(Arc<WebDriver>),
    Native(Arc<dyn Driver>),
}

impl Current {
    fn driver(&self) -> Arc<dyn Driver> {
        match self {
            Current::Web(w) => w.clone(),
            Current::Native(d) => d.clone(),
        }
    }
}

/// What a native driver gets from Henia: its data folder and its process supervision.
pub struct CoreHost {
    pub data_dir: PathBuf,
}

#[async_trait]
impl Host for CoreHost {
    fn data_dir(&self) -> PathBuf {
        self.data_dir.clone()
    }

    fn spawn(
        &self,
        command: &mut tokio::process::Command,
        label: &str,
    ) -> std::io::Result<tokio::process::Child> {
        crate::process::spawn(command, henia_protocol::ProcessKind::Command, label)
    }

    async fn stop_tree(&self, pid: u32) {
        crate::tools::shell::kill_tree(pid).await;
        crate::process::unregister(pid);
    }
}

#[derive(Default)]
pub struct Eyes {
    pub logs: Arc<crate::app_logs::Logs>,
    open: tokio::sync::Mutex<Option<Current>>,
    view: Mutex<View>,
    /// The agent asked for a size and for a theme: a native window is resized, and a
    /// phone switched to dark, only then.
    asked: Mutex<(bool, bool)>,
    /// The session that opened the app, and the origin it opened on.
    owner: Mutex<Option<(String, Option<String>)>>,
}

impl Eyes {
    pub fn view(&self) -> View {
        lock(&self.view).clone()
    }

    pub fn set_view(&self, view: View) {
        *lock(&self.view) = view;
    }

    /// Records that the agent chose a size or a theme.
    pub fn ask(&self, size: bool, theme: bool) {
        let mut asked = lock(&self.asked);
        asked.0 |= size;
        asked.1 |= theme;
    }

    fn eyes_view(&self) -> henia_eyes::View {
        let view = self.view();
        let (sized, themed) = *lock(&self.asked);
        henia_eyes::View {
            width: view.width,
            height: view.height,
            theme: view.theme,
            locale: view.locale,
            sized,
            themed,
        }
    }

    /// Marks the app as opened by `session`, on the origin it shows now.
    pub async fn opened_by(&self, session: &str) {
        let home = self
            .where_now()
            .await
            .ok()
            .and_then(|(url, _)| browser::origin(&url));
        self.logs.set_owner(Some(session), home.clone());
        *lock(&self.owner) = Some((session.to_string(), home));
    }

    /// The session that opened the app.
    pub fn owner(&self) -> Option<String> {
        lock(&self.owner).as_ref().map(|(s, _)| s.clone())
    }

    /// The web origin the app was opened on, `None` for an app on its own scheme.
    pub fn home(&self) -> Option<String> {
        lock(&self.owner).as_ref().and_then(|(_, h)| h.clone())
    }

    pub async fn is_open(&self) -> bool {
        self.driver().await.is_ok()
    }

    /// The driver of the open app.
    pub async fn driver(&self) -> Result<Arc<dyn Driver>, String> {
        match self.open.lock().await.as_ref() {
            Some(c) if c.driver().alive() => Ok(c.driver()),
            _ => Err("No app is open: call app_open first.".into()),
        }
    }

    async fn web(&self) -> Result<Arc<WebDriver>, String> {
        match self.open.lock().await.as_ref() {
            Some(Current::Web(w)) if w.alive() => Ok(w.clone()),
            Some(Current::Native(_)) => Err("This works only on a web page.".into()),
            _ => Err("No app is open: call app_open first.".into()),
        }
    }

    /// The platform and device of a native app; `None` for a web page.
    pub async fn target(&self) -> Option<AppTarget> {
        match self.open.lock().await.as_ref() {
            Some(Current::Native(d)) => Some(d.target()),
            _ => None,
        }
    }

    /// Whether the page is a web address in Henia's own browser, where each site needs
    /// the user's permission. An app the user let Henia start is the user's own.
    pub async fn is_web(&self) -> bool {
        match self.open.lock().await.as_ref() {
            Some(c) => c.driver().is_web(),
            None => false,
        }
    }

    /// Stops the app or the browser, with every process they started.
    pub async fn close(&self) {
        self.logs.reset();
        self.logs.set_owner(None, None);
        *lock(&self.owner) = None;
        *lock(&self.asked) = (false, false);
        let Some(open) = self.open.lock().await.take() else {
            return;
        };
        open.driver().close().await;
    }

    /// Opens a native app's driver in place of what is open.
    pub async fn open_native(&self, driver: Arc<dyn Driver>) -> Result<(), String> {
        let mut open = self.open.lock().await;
        if let Some(old) = open.take() {
            old.driver().close().await;
        }
        *open = Some(Current::Native(driver));
        drop(open);
        self.apply().await
    }

    /// Opens a web address: in the headless browser Henia started, started now if needed.
    pub async fn open_url(&self, data_dir: &Path, url: &str) -> Result<(), String> {
        let mut open = self.open.lock().await;
        let reuse = matches!(open.as_ref(), Some(Current::Web(w)) if w.is_web() && w.alive());
        if !reuse {
            if let Some(old) = open.take() {
                old.driver().close().await;
            }
            let exe = browser::find(data_dir).ok_or(
                "Neither Chrome nor Edge is installed. Henia can download Chromium if you ask it to.",
            )?;
            let profile = data_dir.join("app-profile");
            let (child, port, profile_arg) =
                browser::launch(&exe, &profile, "app eyes", &["--hide-scrollbars=false"]).await?;
            let connected = async {
                let socket = browser::page_socket(port).await?;
                let cdp = Cdp::connect(&socket, self.logs.listener()).await?;
                cdp.call("Page.enable", json!({})).await?;
                cdp.call("Runtime.enable", json!({})).await?;
                crate::app_logs::Logs::enable(&cdp).await;
                Ok::<_, String>(cdp)
            }
            .await;
            let cdp = match connected {
                Ok(cdp) => cdp,
                Err(error) => {
                    browser::stop_profile(&profile_arg).await;
                    return Err(error);
                }
            };
            let (started, arg) = (child.id(), profile_arg.clone());
            let _ = tokio::task::spawn_blocking(move || {
                crate::process::adopt(
                    started,
                    &arg,
                    henia_protocol::ProcessKind::Browser,
                    "app eyes",
                )
            })
            .await;
            *open = Some(Current::Web(Arc::new(WebDriver::new(
                cdp,
                Target::Url,
                Some((child, profile_arg)),
                None,
            ))));
        }
        let web = match open.as_ref() {
            Some(Current::Web(w)) => w.clone(),
            _ => return Err("No app is open.".into()),
        };
        drop(open);
        self.apply().await?;
        let result = web.cdp.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(format!(
                "Cannot open {url}: {error}. Is the dev server running?"
            ));
        }
        browser::Browser::wait_loaded(&web.cdp).await;
        Ok(())
    }

    /// Starts a desktop app with a DevTools port and waits up to `wait` for its window.
    pub async fn open_app(
        &self,
        command: &str,
        cwd: &Path,
        runtime: Runtime,
        wait: Duration,
    ) -> Result<(), String> {
        let mut open = self.open.lock().await;
        if let Some(old) = open.take() {
            old.driver().close().await;
        }
        let port = free_port()?;
        let marker_value = crate::new_id();
        let marker = format!("HENIA_APP_EYES={marker_value}");
        let script = match runtime {
            Runtime::WebView2 => command.to_string(),
            Runtime::Electron => format!("{command} --remote-debugging-port={port}"),
        };
        let mut process = crate::tools::shell::shell_command(&script);
        process
            .current_dir(cwd)
            .env("HENIA_APP_EYES", &marker_value)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if runtime == Runtime::WebView2 {
            process.env(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                format!("--remote-debugging-port={port}"),
            );
        }
        let mut child =
            crate::process::spawn(&mut process, henia_protocol::ProcessKind::Command, "app")
                .map_err(|e| format!("Cannot start `{command}`: {e}"))?;
        let tail = Arc::new(Mutex::new(String::new()));
        collect(child.stdout.take(), tail.clone());
        collect(child.stderr.take(), tail.clone());
        let deadline = tokio::time::Instant::now() + wait;
        let socket = loop {
            if let Ok(socket) = browser::page_socket(port).await {
                break Ok(socket);
            }
            // A shell that started a windowed program ends at once with success; the
            // program runs on, found by its marker. Only a failure ends the wait.
            if let Ok(Some(status)) = child.try_wait() {
                if !status.success() {
                    break Err(format!(
                        "`{command}` ended ({status}) before its window opened."
                    ));
                }
            }
            if tokio::time::Instant::now() >= deadline {
                break Err(format!(
                    "The app opened no DevTools port within {} s. {}",
                    wait.as_secs(),
                    match runtime {
                        Runtime::WebView2 => "If it was already running, close it first: WebView2 then hands the window to the running copy and ignores the port. A build that takes long needs a longer wait_seconds.",
                        Runtime::Electron => "The command must start Electron itself (for example `npx electron .`), so the port switch reaches it.",
                    }
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        };
        let socket = match socket {
            Ok(socket) => socket,
            Err(error) => {
                WebDriver::stop_parts(None, Some((child, marker))).await;
                let output = lock(&tail).trim().to_string();
                return Err(if output.is_empty() {
                    error
                } else {
                    format!("{error}\nLast output:\n{output}")
                });
            }
        };
        let cdp = match Cdp::connect(&socket, self.logs.listener()).await {
            Ok(cdp) => cdp,
            Err(error) => {
                WebDriver::stop_parts(None, Some((child, marker))).await;
                return Err(error);
            }
        };
        let _ = cdp.call("Page.enable", json!({})).await;
        let _ = cdp.call("Runtime.enable", json!({})).await;
        browser::Browser::wait_loaded(&cdp).await;
        *open = Some(Current::Web(Arc::new(WebDriver::new(
            cdp,
            Target::App {
                command: command.into(),
            },
            None,
            Some((child, marker)),
        ))));
        drop(open);
        self.apply().await
    }

    /// Attaches to an app that already listens on a DevTools port.
    pub async fn attach(&self, port: u16) -> Result<(), String> {
        let mut open = self.open.lock().await;
        if let Some(old) = open.take() {
            old.driver().close().await;
        }
        let socket = browser::page_socket(port)
            .await
            .map_err(|e| format!("Nothing answers DevTools on port {port}: {e}"))?;
        let cdp = Cdp::connect(&socket, self.logs.listener()).await?;
        let _ = cdp.call("Page.enable", json!({})).await;
        let _ = cdp.call("Runtime.enable", json!({})).await;
        *open = Some(Current::Web(Arc::new(WebDriver::new(
            cdp,
            Target::Port(port),
            None,
            None,
        ))));
        drop(open);
        self.apply().await
    }

    /// Sets the app to the current view, as far as its platform allows.
    pub async fn apply(&self) -> Result<(), String> {
        self.apply_view().await.map(|_| ())
    }

    /// The same, saying what was applied.
    pub async fn apply_view(&self) -> Result<Applied, String> {
        let view = self.eyes_view();
        self.driver().await?.apply(&view).await
    }

    /// The page's address and title, or the native app's.
    pub async fn where_now(&self) -> Result<(String, String), String> {
        self.driver().await?.location().await
    }

    /// A PNG of the window as it is, after it settles.
    pub async fn shot(&self) -> Result<Vec<u8>, String> {
        self.apply().await?;
        Ok(self.driver().await?.shot().await?.png)
    }

    /// The outline of the elements in the window, or of those under `selector`.
    pub async fn outline(&self, selector: Option<&str>) -> Result<String, String> {
        self.driver().await?.outline(selector).await
    }

    /// Measures the layout as it is now.
    pub async fn check_now(&self, selector: Option<&str>) -> Result<Vec<Raw>, String> {
        let driver = self.driver().await?;
        // The web rules measure the page itself; native rules need the pixels.
        let shot = if driver.target().platform == AppPlatform::Web {
            Shot {
                png: Vec::new(),
                width: 0,
                height: 0,
            }
        } else {
            driver.shot().await?
        };
        driver.check(selector, &shot).await
    }

    /// Shoots and measures the app at each size in each theme, then goes back to the view
    /// it was in. The shots are saved in `folder`. A native app shows the sizes and themes
    /// its platform allows: each shot says what it really was.
    pub async fn check(
        &self,
        sizes: &[(u32, u32)],
        themes: &[AppTheme],
        selector: Option<&str>,
        folder: &Path,
    ) -> Result<(Vec<UiShot>, Vec<UiFinding>), String> {
        self.check_asked(sizes, themes, selector, folder, (false, false))
            .await
    }

    /// The same, with the sizes and themes asked for this check only: a native window is
    /// resized and a phone switched to dark for it, then put back as they were.
    pub async fn check_asked(
        &self,
        sizes: &[(u32, u32)],
        themes: &[AppTheme],
        selector: Option<&str>,
        folder: &Path,
        asked: (bool, bool),
    ) -> Result<(Vec<UiShot>, Vec<UiFinding>), String> {
        let before = self.view();
        let before_asked = *lock(&self.asked);
        let driver = self.driver().await?;
        let native = driver.target().platform != AppPlatform::Web;
        // Where a native app is now, to go back to.
        let start = if native {
            Some(driver.apply(&self.eyes_view()).await?)
        } else {
            None
        };
        {
            let mut now = lock(&self.asked);
            now.0 |= asked.0;
            now.1 |= asked.1;
        }
        let mut shots = Vec::new();
        let mut found = Vec::new();
        let measured = async {
            for &(width, height) in sizes {
                for &theme in themes {
                    self.set_view(View {
                        width,
                        height,
                        theme,
                        locale: before.locale.clone(),
                    });
                    let applied = self.apply_view().await?;
                    let shot = driver.shot().await?;
                    let raws = driver.check(selector, &shot).await?;
                    // A native app that kept its size or theme gives the same shot twice: it
                    // is checked once.
                    let seen = native
                        && shots.iter().any(|s: &UiShot| {
                            s.width == shot.width
                                && s.height == shot.height
                                && s.theme == applied.theme
                        });
                    if seen {
                        continue;
                    }
                    let path = folder.join(format!("{}.png", crate::new_id()));
                    std::fs::write(&path, &shot.png).map_err(|e| e.to_string())?;
                    found.push((shots.len() as u32, raws));
                    shots.push(UiShot {
                        frame_path: Some(path.display().to_string()),
                        width: shot.width,
                        height: shot.height,
                        theme: applied.theme,
                    });
                }
            }
            Ok::<_, String>(())
        }
        .await;
        // Back to the view the agent chose, whatever happened.
        self.set_view(before);
        let now = *lock(&self.asked);
        *lock(&self.asked) = before_asked;
        match start {
            Some(start) => {
                let mut back = self.eyes_view();
                back.width = start.width;
                back.height = start.height;
                back.theme = start.theme;
                back.sized = now.0;
                back.themed = now.1;
                let _ = driver.apply(&back).await;
            }
            None => {
                let _ = self.apply().await;
            }
        }
        measured?;
        Ok((shots, merge(found)))
    }

    /// Whether a native app is open (not a web page).
    pub async fn is_native(&self) -> bool {
        matches!(self.open.lock().await.as_ref(), Some(Current::Native(_)))
    }

    /// Where `selector` is: a CSS selector on a web page, a native selector elsewhere.
    pub async fn locate(&self, selector: &str) -> Result<Located, String> {
        self.driver().await?.locate(selector).await
    }

    pub async fn act(&self, action: Action) -> Result<Option<String>, String> {
        self.driver().await?.act(action).await
    }

    pub async fn click(&self, x: f64, y: f64) -> Result<(), String> {
        self.act(Action::Tap { x, y, node: None }).await.map(|_| ())
    }

    pub async fn focus_is_secret(&self) -> Result<bool, String> {
        self.driver().await?.focus_is_secret().await
    }

    pub async fn type_text(&self, text: &str) -> Result<(), String> {
        self.act(Action::Type { text: text.into() })
            .await
            .map(|_| ())
    }

    pub async fn key(&self, key: &str) -> Result<(), String> {
        self.act(Action::Key { key: key.into() }).await.map(|_| ())
    }

    pub async fn scroll(&self, x: f64, y: f64, delta_y: f64) -> Result<(), String> {
        self.act(Action::Scroll {
            x,
            y,
            delta: delta_y,
        })
        .await
        .map(|_| ())
    }

    /// Opens an address in the page that is open, whatever runs it.
    pub async fn navigate(&self, url: &str) -> Result<(), String> {
        self.act(Action::Navigate { url: url.into() })
            .await
            .map(|_| ())
    }

    /// Runs a script in the web page that is open.
    pub async fn script(&self, expression: &str) -> Result<Value, String> {
        self.web().await?.script(expression).await
    }

    /// Waits until `selector` finds a shown element, up to `timeout`.
    pub async fn wait_for(&self, selector: &str, timeout: Duration) -> Result<(), String> {
        self.act(Action::WaitFor {
            selector: selector.into(),
            timeout_ms: timeout.as_millis() as u64,
        })
        .await
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::UiRule;

    fn raw(rule: UiRule, severity: UiSeverity, selector: &str) -> Raw {
        Raw {
            rule,
            severity,
            selector: selector.into(),
            rect: UiRect {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            },
            measure: "1px".into(),
            reason: "r".into(),
        }
    }

    #[test]
    fn sizes_and_themes() {
        assert_eq!(parse_size("1920x1080"), Ok((1920, 1080)));
        assert_eq!(parse_size("phone"), Ok((390, 844)));
        assert_eq!(parse_size(" 800 × 600 "), Ok((800, 600)));
        assert_eq!(parse_size("1024*768"), Ok((1024, 768)));
        assert!(parse_size("100x100").is_err());
        assert!(parse_size("wide").is_err());
        assert!(parse_size("1x").is_err());
        assert_eq!(parse_theme("Dark"), Ok(AppTheme::Dark));
        assert!(parse_theme("sepia").is_err());
    }

    #[test]
    fn a_problem_found_in_several_shots_is_listed_once_errors_first() {
        let merged = merge(vec![
            (
                0,
                vec![
                    raw(UiRule::Contrast, UiSeverity::Warning, ".a"),
                    raw(UiRule::Clipped, UiSeverity::Error, ".b"),
                ],
            ),
            (
                1,
                vec![
                    raw(UiRule::Contrast, UiSeverity::Error, ".a"),
                    raw(UiRule::Clipped, UiSeverity::Error, ".b"),
                    raw(UiRule::TapTarget, UiSeverity::Warning, ".c"),
                ],
            ),
        ]);
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].selector, ".a");
        assert_eq!(merged[0].severity, UiSeverity::Error);
        assert_eq!(merged[0].shots, vec![0, 1]);
        assert_eq!(merged[1].selector, ".b");
        assert_eq!(merged[1].shots, vec![0, 1]);
        assert_eq!(merged[2].rule, UiRule::TapTarget);
        assert_eq!(merged[2].shots, vec![1]);
    }

    #[test]
    fn the_model_reads_every_finding_with_its_shots() {
        let result = ToolResult::UiCheck {
            url: "http://localhost:5173/".into(),
            shots: vec![henia_protocol::UiShot {
                frame_path: Some("a.png".into()),
                width: 1100,
                height: 720,
                theme: AppTheme::Dark,
            }],
            findings: merge(vec![(
                0,
                vec![raw(UiRule::TextCut, UiSeverity::Error, ".t")],
            )]),
            target: None,
        };
        let text = model_text(&result);
        assert!(text.contains("1 problem."), "{text}");
        assert!(text.contains("Shot 1: 1100x720 dark, a.png"), "{text}");
        assert!(
            text.contains("[error] text_cut `.t` @1,2 3x4 (shot 1): r"),
            "{text}"
        );
    }

    #[test]
    fn the_model_reads_the_platform_and_device() {
        let target = AppTarget {
            platform: AppPlatform::Android,
            device: Some("Pixel 6".into()),
            virtual_device: true,
            os: Some("Android 16".into()),
            app: Some("com.android.settings".into()),
            flutter: false,
        };
        assert_eq!(
            target_text(&target),
            "Pixel 6 emulator, Android 16, com.android.settings"
        );
        let result = ToolResult::AppView {
            url: "android://com.android.settings/com.android.settings.Settings".into(),
            title: "Settings".into(),
            frame_path: None,
            width: 1080,
            height: 2400,
            theme: AppTheme::Light,
            locale: None,
            click: None,
            outline: "button \"Network\" @0,0 10x10".into(),
            target: Some(target),
        };
        let text = model_text(&result);
        assert!(
            text.contains("On Pixel 6 emulator, Android 16, com.android.settings."),
            "{text}"
        );
        let ios = AppTarget {
            platform: AppPlatform::Ios,
            device: Some("iPhone 16".into()),
            virtual_device: true,
            os: Some("iOS 18.2".into()),
            app: None,
            flutter: true,
        };
        assert_eq!(
            target_text(&ios),
            "iPhone 16 simulator, iOS 18.2, Flutter inspector"
        );
    }
}
