//! The agent's app eyes: `app_open`, `app_view`, `app_act` and `ui_check`, for web pages and
//! for native apps (Android, iOS simulator, macOS, Windows, Linux, Flutter) through one
//! driver interface. A web address needs its site's permission like the browser tools;
//! starting a program, attaching to a DevTools port, a device or a window asks like Computer
//! Use, once or always for the project. The agent never types into a password field, and
//! plan mode only looks.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use henia_protocol::{
    AppTheme, BrowserPoint, PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
    ToolCall, ToolResult,
};
use henia_provider::ToolDef;
use serde_json::{json, Value};

use super::Session;
use crate::app_eyes::{self, Runtime};
use crate::browser;
use henia_eyes::driver::Action;

pub(super) const NAMES: [&str; 4] = ["app_open", "app_view", "app_act", "ui_check"];

const SIZES: &str = "1920x1080, 1440x900, 1100x720, phone (390x844) or WIDTHxHEIGHT";

pub(super) fn defs() -> Vec<ToolDef> {
    let def = |name: &str, description: &str, parameters: Value| ToolDef {
        name: name.into(),
        description: description.into(),
        parameters,
    };
    vec![
        def(
            NAMES[0],
            "Open the app you are building to see it as it really runs. A web app: `url` (a dev server; with no arguments the app of the latest \"app is running\" card), `command` to start a desktop app built with web tech (Tauri/WebView2 or Electron, `runtime`), or `port` of an app with a DevTools port. A native app: Android with `package` (or `app` an .apk) on `device` (a serial, an AVD name to boot, or `emulator` for the running one); the iOS simulator with `bundle_id` (or `app` a .app) on `device` (a simulator name or UDID); a desktop app by `window` title, `process` name or number, or `app` a program to start with `args`. `flutter` (the VM service address `flutter run` prints, or `auto` on Android) reads a debug Flutter app's widget tree with real boxes. `list` shows the devices, emulators, simulators and windows there are. Returns a shot and an outline of the elements with selectors and boxes. Henia stops what it started when the app is closed.",
            json!({ "type": "object", "properties": {
                "url": { "type": "string" },
                "command": { "type": "string", "description": "Starts the app, in the project folder unless `cwd` is given." },
                "runtime": { "type": "string", "enum": ["webview2", "electron"], "description": "Default webview2 (Tauri)." },
                "cwd": { "type": "string" },
                "port": { "type": "integer" },
                "platform": { "type": "string", "enum": ["android", "ios", "desktop"], "description": "When the other arguments leave it open." },
                "package": { "type": "string", "description": "Android package, started on open." },
                "bundle_id": { "type": "string", "description": "iOS bundle id, started on open." },
                "app": { "type": "string", "description": "An .apk, a simulator .app, or a desktop program to start." },
                "args": { "type": "array", "items": { "type": "string" } },
                "device": { "type": "string" },
                "window": { "type": "string", "description": "Part of a desktop window's title." },
                "process": { "type": "string" },
                "flutter": { "type": "string", "description": "A debug Flutter app's VM service address, or `auto` on Android to find it in the log." },
                "headless": { "type": "boolean", "description": "An emulator Henia boots runs without a window." },
                "list": { "type": "boolean" },
                "wait_seconds": { "type": "integer", "description": "How long the app may take to open its window or the emulator to boot, default 120, at most 900." }
            } }),
        ),
        def(
            NAMES[1],
            &format!("Look at the open app: a shot at a window size ({SIZES}), in the light or dark color scheme and an optional locale (`en`, `ru`, `ar`...), with the outline of the elements in the window (or under `selector`). The size, theme and locale stay for the next calls. A native app takes what its platform allows: a desktop window is resized, a phone or simulator keeps its screen and switches dark mode, an Android app takes the locale per app; the answer says what applied."),
            json!({ "type": "object", "properties": {
                "size": { "type": "string" },
                "theme": { "type": "string", "enum": ["light", "dark"] },
                "locale": { "type": "string", "description": "A BCP 47 tag; an empty string goes back to the default." },
                "selector": { "type": "string" }
            } }),
        ),
        def(
            NAMES[2],
            "Act on the open app to reach a state before looking: click (a selector, or x and y of the last shot; tap is the same), type (into the focused field, or the one `selector` finds; never passwords), key (Enter, Tab, Escape, Backspace, Delete, arrows; on native apps also Home, End, PageUp, PageDown, F1-F12 and ctrl+, shift+, alt+, meta+), scroll (delta in pixels, at a selector or x, y), swipe (x, y to x2, y2, or `direction` up, down, left, right), long_press, navigate (a url), wait (until a selector shows, timeout_ms), back, home, reload, launch and stop (the native app), logs (its recent log lines), or close (stop the app and everything Henia started for it). On a web page a selector is CSS; on a native app it is the selector of an outline line (`id=...`, `role \"label\"`, `text=...`, with [N] for the Nth). Returns a shot and the outline.",
            json!({ "type": "object", "properties": {
                "action": { "type": "string", "enum": ["click", "tap", "type", "key", "scroll", "swipe", "long_press", "navigate", "wait", "back", "home", "reload", "launch", "stop", "logs", "close"] },
                "selector": { "type": "string" },
                "x": { "type": "number" }, "y": { "type": "number" },
                "x2": { "type": "number" }, "y2": { "type": "number" },
                "direction": { "type": "string", "enum": ["up", "down", "left", "right"] },
                "duration_ms": { "type": "integer" },
                "text": { "type": "string" },
                "key": { "type": "string" },
                "url": { "type": "string" },
                "delta": { "type": "number" },
                "lines": { "type": "integer", "description": "logs: how many, default 200." },
                "timeout_ms": { "type": "integer" }
            }, "required": ["action"] }),
        ),
        def(
            NAMES[3],
            &format!("Measure the layout of the open app (or of `url`) at one or several sizes ({SIZES}; default 1920x1080 and 1100x720) in both color schemes (or `themes`), and list real problems with a selector, box, measured value and reason: text not centered on its icon, elements clipped by their container or the window, sideways page scroll, containers that hold more than they show and cannot scroll, empty boxes with a border or background, text contrast below WCAG AA, controls smaller than 24px with no room around them, controls covering each other, text cut off with no ellipsis or tooltip, and grids broken by an empty item that takes a row or by a hole. Only what is in the window is checked: to check more, scroll or act before. On a native app (by default at its size and theme now) the rules work on its element tree and the shot's pixels: elements cut by the screen or a parent, controls covering each other, tap targets below 48dp (Android), 44pt (iOS) or 24px (desktop), text cut where the platform says so, text contrast measured on the pixels, and empty lists."),
            json!({ "type": "object", "properties": {
                "url": { "type": "string" },
                "sizes": { "type": "array", "items": { "type": "string" } },
                "themes": { "type": "array", "items": { "type": "string", "enum": ["light", "dark"] } },
                "selector": { "type": "string" }
            } }),
        ),
    ]
}

/// Where to act: x and y of the last shot, or the middle of what a selector finds (with the
/// element, which a native driver acts on through its own pattern).
async fn point(
    eyes: &crate::app_eyes::Eyes,
    xy: (Option<f64>, Option<f64>),
    selector: Option<&str>,
) -> Result<henia_eyes::Located, String> {
    match (xy, selector) {
        ((Some(x), Some(y)), _) => Ok(henia_eyes::Located { x, y, node: None }),
        (_, Some(selector)) => eyes.locate(selector).await,
        _ => Err("Give x and y, or a selector.".to_string()),
    }
}

impl Session {
    pub(super) async fn run_eyes(self: &Arc<Self>, call: &ToolCall) -> (ToolResult, bool) {
        match self.eyes_action(call).await {
            Ok(result) => (result, false),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    pub(crate) async fn review_capture(
        self: &Arc<Self>,
    ) -> Result<henia_protocol::ReviewScreen, String> {
        let call = ToolCall {
            id: crate::new_id(),
            name: "app_view".into(),
            arguments: "{}".into(),
        };
        let (result, failed) = self.run_eyes(&call).await;
        if failed {
            return Err(match result {
                ToolResult::Text { text } => text,
                _ => "Could not capture the app.".into(),
            });
        }
        let ToolResult::AppView {
            frame_path: Some(frame_path),
            url,
            title,
            width,
            height,
            ..
        } = result
        else {
            return Err("The app did not return a screenshot.".into());
        };
        let tree = self.shared.eyes.driver().await?.tree().await?;
        let selectors = tree.selectors();
        let targets = tree
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(i, node)| {
                let selector = selectors.get(i)?.clone();
                Some(henia_protocol::ReviewTarget {
                    selector,
                    rect: node.rect.map(|r| henia_protocol::UiRect {
                        x: r.x,
                        y: r.y,
                        width: r.width,
                        height: r.height,
                    }),
                })
            })
            .collect();
        Ok(henia_protocol::ReviewScreen {
            frame_path,
            url,
            title,
            width,
            height,
            targets,
        })
    }

    pub(crate) async fn review_action(
        self: &Arc<Self>,
        action: &str,
        args: serde_json::Value,
    ) -> Result<henia_protocol::ReviewScreen, String> {
        let mut args = args;
        args["action"] = serde_json::Value::String(action.to_string());
        let call = ToolCall {
            id: crate::new_id(),
            name: "app_act".into(),
            arguments: serde_json::to_string(&args).map_err(|e| e.to_string())?,
        };
        let (result, failed) = self.run_eyes(&call).await;
        if failed {
            return Err(match result {
                ToolResult::Text { text } => text,
                _ => "The app action failed.".into(),
            });
        }
        self.review_capture().await
    }

    /// Starting a program or attaching to a port runs code as the user: asks unless the
    /// user allowed exactly this command or port always for the project, or gave full
    /// access. Any other command, or the same one with more chained to it, asks again.
    async fn allow_program(
        &self,
        call: &ToolCall,
        rule: String,
        shown: String,
        starts: bool,
        can_always: bool,
    ) -> Result<(), String> {
        let info = self.info();
        match info.permission_mode {
            PermissionMode::FullAccess => return Ok(()),
            PermissionMode::Plan if starts => {
                return Err("The session is in plan mode (read only): no app is started.".into())
            }
            _ => {}
        }
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        // A target that cannot be allowed always is asked about every time.
        if can_always && rules.iter().any(|r| r.trim() == rule) {
            return Ok(());
        }
        let request = PermissionRequest {
            request_id: crate::new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind: PermissionKind::Tool,
            command: Some(shown),
            path: None,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always,
            title: Some(if starts {
                "Start the app to look at it".into()
            } else {
                "Look at the app and use it".into()
            }),
            scope: None,
            secret: None,
            removal: None,
        };
        match self.ask_user(request).await {
            Some(PermissionDecision::AllowOnce) => Ok(()),
            Some(PermissionDecision::AllowAlways { .. }) => {
                let _ = self.shared.store.add_rule(&info.project_path, &rule);
                Ok(())
            }
            _ => Err("The user did not allow starting the app.".into()),
        }
    }

    /// A page must stay on sites the user allowed. An app the user let Henia start or
    /// attach to may show its own origin (or its own scheme, `tauri://`); any other web
    /// address it leads to needs the site's permission like the browser.
    async fn allow_page(&self, call: &ToolCall) -> Result<(), String> {
        let eyes = &self.shared.eyes;
        let (url, _) = eyes.where_now().await?;
        if url == "about:blank" {
            return Ok(());
        }
        let origin = browser::origin(&url);
        if !eyes.is_web().await && (origin.is_none() || origin == eyes.home()) {
            return Ok(());
        }
        if let Err(refusal) = self.allow_site(call, &url).await {
            let _ = eyes.navigate("about:blank").await;
            return Err(refusal);
        }
        Ok(())
    }

    async fn eyes_action(self: &Arc<Self>, call: &ToolCall) -> Result<ToolResult, String> {
        let args: Value = serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        })
        .map_err(|e| format!("The arguments are not valid JSON ({e})."))?;
        let eyes = &self.shared.eyes;
        let text = |key: &str| args[key].as_str().map(str::trim).filter(|s| !s.is_empty());
        let mut click = None;
        let mut note: Option<String> = None;
        // The app belongs to the session that opened it: another session opens it again,
        // with its own permissions.
        let reopens = call.name == "app_open" || (call.name == "ui_check" && text("url").is_some());
        if !reopens && eyes.is_open().await && eyes.owner().as_deref() != Some(self.id.as_str()) {
            return Err(
                "Another session has the app open: call app_open to open it in this one.".into(),
            );
        }
        match call.name.as_str() {
            "app_open" => {
                let project = PathBuf::from(self.info().project_path);
                let host: Arc<dyn henia_eyes::Host> = Arc::new(app_eyes::CoreHost {
                    data_dir: self.shared.data_dir.clone(),
                });
                if args["list"].as_bool() == Some(true) {
                    self.allow_program(
                        call,
                        "tool:app_open:list".into(),
                        "app_open: list the devices, emulators, simulators and windows".into(),
                        false,
                        true,
                    )
                    .await?;
                    return Ok(ToolResult::Text {
                        text: henia_eyes::open::list(host).await,
                    });
                }
                if let Some(target) = henia_eyes::open::parse(&args, &project)? {
                    self.allow_program(
                        call,
                        target.rule(),
                        target.shown(),
                        target.starts(),
                        target.can_always(),
                    )
                    .await?;
                    let driver = henia_eyes::open::open(host, target).await?;
                    eyes.open_native(driver).await?;
                } else if let Some(command) = text("command") {
                    let runtime = match text("runtime").unwrap_or("webview2") {
                        "electron" => Runtime::Electron,
                        "webview2" | "tauri" => Runtime::WebView2,
                        other => {
                            return Err(format!(
                                "`{other}` is not a runtime: use webview2 or electron."
                            ))
                        }
                    };
                    let cwd = match text("cwd") {
                        Some(dir) => {
                            let dir = PathBuf::from(dir);
                            if dir.is_absolute() {
                                dir
                            } else {
                                project.join(dir)
                            }
                        }
                        None => project,
                    };
                    // The rule names the folder and the runtime too: the same command
                    // elsewhere is another program.
                    let cwd = cwd
                        .canonicalize()
                        .map_err(|e| format!("The folder {} cannot be used: {e}", cwd.display()))?;
                    let runtime_name = match runtime {
                        Runtime::WebView2 => "webview2",
                        Runtime::Electron => "electron",
                    };
                    self.allow_program(
                        call,
                        format!(
                            "tool:app_open:command:{runtime_name}:{}:{command}",
                            cwd.display()
                        ),
                        format!("app_open ({runtime_name}) in {}: {command}", cwd.display()),
                        true,
                        true,
                    )
                    .await?;
                    let wait = args["wait_seconds"].as_u64().unwrap_or(120).clamp(5, 900);
                    eyes.open_app(
                        command,
                        &cwd,
                        runtime,
                        Duration::from_secs(wait),
                        &self.sandbox(),
                    )
                    .await?;
                } else if let Some(port) = args["port"].as_u64() {
                    let port = u16::try_from(port).map_err(|_| "The port is out of range.")?;
                    self.allow_program(
                        call,
                        format!("tool:app_open:port:{port}"),
                        format!("app_open: attach to DevTools port {port}"),
                        true,
                        true,
                    )
                    .await?;
                    eyes.attach(port).await?;
                } else {
                    let url = match text("url") {
                        Some(url) => url.to_string(),
                        None => crate::apps::running_url()
                            .ok_or("No app is running here: give a url, a command or a port.")?,
                    };
                    let url = if url.contains("://") {
                        url
                    } else {
                        format!("http://{url}")
                    };
                    self.allow_site(call, &url).await?;
                    eyes.open_url(&self.shared.data_dir, &url).await?;
                }
                eyes.opened_by(&self.id).await;
            }
            "app_view" => {
                let mut view = eyes.view();
                if let Some(size) = text("size") {
                    (view.width, view.height) = app_eyes::parse_size(size)?;
                }
                if let Some(theme) = text("theme") {
                    view.theme = app_eyes::parse_theme(theme)?;
                }
                eyes.ask(text("size").is_some(), text("theme").is_some());
                if let Some(locale) = args["locale"].as_str() {
                    let locale = locale.trim();
                    if !locale.is_empty()
                        && !locale
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        return Err(format!("`{locale}` is not a locale tag."));
                    }
                    view.locale = (!locale.is_empty()).then(|| locale.replace('_', "-"));
                }
                eyes.set_view(view);
            }
            "app_act" => {
                let action = match text("action").ok_or("An action is needed.")? {
                    "tap" => "click",
                    other => other,
                };
                let acts = matches!(
                    action,
                    "click"
                        | "type"
                        | "key"
                        | "navigate"
                        | "swipe"
                        | "long_press"
                        | "home"
                        | "launch"
                        | "stop"
                );
                // On a native app going back, reloading or scrolling changes it too.
                let acts = acts
                    || (eyes.is_native().await && matches!(action, "back" | "reload" | "scroll"));
                if acts && self.info().permission_mode == PermissionMode::Plan {
                    return Err(
                        "The session is in plan mode (read only): no clicking, typing or opening addresses.".into(),
                    );
                }
                if action == "close" {
                    eyes.close().await;
                    return Ok(ToolResult::Text {
                        text: "The app is closed, with everything Henia started for it.".into(),
                    });
                }
                if action == "logs" {
                    let lines = args["lines"].as_u64().unwrap_or(200) as usize;
                    let logs = eyes.driver().await?.logs(lines).await?;
                    return Ok(ToolResult::Text {
                        text: if logs.lines.is_empty() {
                            format!("No log lines ({}).", logs.source)
                        } else {
                            format!(
                                "The last {} lines of the app's log ({}):\n{}",
                                logs.lines.len(),
                                logs.source,
                                logs.lines.join("\n")
                            )
                        },
                    });
                }
                self.allow_page(call).await?;
                let xy = (args["x"].as_f64(), args["y"].as_f64());
                let selector = text("selector");
                let ms = |default: u64| {
                    args["duration_ms"]
                        .as_u64()
                        .unwrap_or(default)
                        .clamp(10, 10_000)
                };
                match action {
                    "click" => {
                        let at = point(eyes, xy, selector).await?;
                        click = Some(BrowserPoint { x: at.x, y: at.y });
                        note = eyes
                            .act(Action::Tap {
                                x: at.x,
                                y: at.y,
                                node: at.node,
                            })
                            .await?;
                    }
                    "long_press" => {
                        let at = point(eyes, xy, selector).await?;
                        click = Some(BrowserPoint { x: at.x, y: at.y });
                        eyes.act(Action::LongPress {
                            x: at.x,
                            y: at.y,
                            ms: ms(800),
                        })
                        .await?;
                    }
                    "type" => {
                        if let Some(selector) = text("selector") {
                            let at = eyes.locate(selector).await?;
                            eyes.act(Action::Tap {
                                x: at.x,
                                y: at.y,
                                node: at.node,
                            })
                            .await?;
                        }
                        if eyes.focus_is_secret().await? {
                            return Err("The focused field takes a password or a code. Only the user signs in: ask them to.".into());
                        }
                        eyes.type_text(args["text"].as_str().ok_or("Text is needed.")?)
                            .await?;
                    }
                    "key" => eyes.key(text("key").ok_or("A key is needed.")?).await?,
                    "scroll" => {
                        let (x, y) = match point(eyes, xy, selector).await {
                            Ok(p) => (p.x, p.y),
                            Err(_) => {
                                let view = eyes.view();
                                let (w, h) = if eyes.is_native().await {
                                    let a = eyes.apply_view().await?;
                                    (a.width, a.height)
                                } else {
                                    (view.width, view.height)
                                };
                                (f64::from(w) / 2.0, f64::from(h) / 2.0)
                            }
                        };
                        eyes.scroll(x, y, args["delta"].as_f64().unwrap_or(600.0))
                            .await?;
                    }
                    "swipe" => {
                        let applied = eyes.apply_view().await?;
                        let (w, h) = (f64::from(applied.width), f64::from(applied.height));
                        let (x, y, x2, y2) = match (
                            text("direction"),
                            xy,
                            args["x2"].as_f64(),
                            args["y2"].as_f64(),
                        ) {
                            // A swipe up moves the finger up: the content goes down.
                            (Some("up"), ..) => (w / 2.0, h * 0.75, w / 2.0, h * 0.25),
                            (Some("down"), ..) => (w / 2.0, h * 0.25, w / 2.0, h * 0.75),
                            (Some("left"), ..) => (w * 0.8, h / 2.0, w * 0.2, h / 2.0),
                            (Some("right"), ..) => (w * 0.2, h / 2.0, w * 0.8, h / 2.0),
                            (Some(other), ..) => {
                                return Err(format!(
                                    "`{other}` is not a direction: use up, down, left or right."
                                ))
                            }
                            (None, (Some(x), Some(y)), Some(x2), Some(y2)) => (x, y, x2, y2),
                            _ => return Err("Give a direction, or x, y, x2 and y2.".into()),
                        };
                        eyes.act(Action::Swipe {
                            x,
                            y,
                            x2,
                            y2,
                            ms: ms(300),
                        })
                        .await?;
                    }
                    "navigate" => {
                        let url = text("url").ok_or("A url is needed.")?;
                        let origin = browser::origin(url)
                            .ok_or("Only http and https addresses can be opened.")?;
                        if eyes.is_web().await || Some(origin) != eyes.home() {
                            self.allow_site(call, url).await?;
                        }
                        eyes.navigate(url).await?;
                    }
                    "wait" => {
                        let selector =
                            text("selector").ok_or("A selector to wait for is needed.")?;
                        let ms = args["timeout_ms"]
                            .as_u64()
                            .unwrap_or(10_000)
                            .clamp(100, 120_000);
                        eyes.wait_for(selector, Duration::from_millis(ms)).await?;
                    }
                    "back" => {
                        eyes.act(Action::Back).await?;
                    }
                    "reload" => {
                        eyes.act(Action::Reload).await?;
                    }
                    "home" => {
                        eyes.act(Action::Home).await?;
                    }
                    "launch" => {
                        eyes.act(Action::Launch).await?;
                    }
                    "stop" => {
                        eyes.act(Action::Stop).await?;
                    }
                    other => return Err(format!("`{other}` is not an action.")),
                }
            }
            "ui_check" => return self.ui_check(call, &args).await,
            _ => {}
        }
        // Where it led: a link may have left the allowed site.
        self.allow_page(call).await?;
        // An action's target may have disappeared; only app_view filters the result.
        let selector = (call.name == "app_view")
            .then(|| text("selector"))
            .flatten();
        self.app_view_result(selector, click, note).await
    }

    fn eyes_folder(&self) -> Result<PathBuf, String> {
        let folder = self.shared.data_dir.join("app").join(&self.id);
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        Ok(folder)
    }

    async fn app_view_result(
        &self,
        selector: Option<&str>,
        click: Option<BrowserPoint>,
        note: Option<String>,
    ) -> Result<ToolResult, String> {
        let eyes = &self.shared.eyes;
        let applied = eyes.apply_view().await?;
        let png = eyes.shot().await?;
        let (url, title) = eyes.where_now().await?;
        let mut outline = eyes.outline(selector).await?;
        // How an action went, and what the platform did not apply, come first.
        let said: Vec<String> = note.into_iter().chain(applied.notes).collect();
        if !said.is_empty() {
            outline = format!("{}\n\n{outline}", said.join("\n"));
        }
        let path = self.eyes_folder()?.join(format!("{}.png", crate::new_id()));
        std::fs::write(&path, &png).map_err(|e| e.to_string())?;
        // A web page is shown at the view's size; a native app at its own.
        let (width, height) = match eyes.target().await {
            Some(_) => henia_eyes::image::png_size(&png).unwrap_or((applied.width, applied.height)),
            None => (applied.width, applied.height),
        };
        Ok(ToolResult::AppView {
            url,
            title,
            frame_path: Some(path.display().to_string()),
            width,
            height,
            theme: applied.theme,
            locale: applied.locale,
            click,
            outline,
            target: eyes.target().await,
        })
    }

    async fn ui_check(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, String> {
        let eyes = &self.shared.eyes;
        // The site the user just allowed for this call is not asked about again.
        let mut allowed = None;
        if let Some(url) = args["url"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let url = if url.contains("://") {
                url.to_string()
            } else {
                format!("http://{url}")
            };
            self.allow_site(call, &url).await?;
            allowed = browser::origin(&url);
            eyes.open_url(&self.shared.data_dir, &url).await?;
            eyes.opened_by(&self.id).await;
        } else if !eyes.is_open().await {
            match crate::apps::running_url() {
                Some(url) => {
                    self.allow_site(call, &url).await?;
                    allowed = browser::origin(&url);
                    eyes.open_url(&self.shared.data_dir, &url).await?;
                    eyes.opened_by(&self.id).await;
                }
                None => return Err("No app is open: call app_open first, or give a url.".into()),
            }
        }
        let here = eyes.where_now().await?.0;
        if allowed.is_none() || browser::origin(&here) != allowed {
            self.allow_page(call).await?;
        }
        let list = |key: &str| -> Vec<String> {
            args[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let native = eyes.is_native().await;
        let mut sizes = Vec::new();
        for size in list("sizes") {
            sizes.push(app_eyes::parse_size(&size)?);
        }
        let mut themes = Vec::new();
        for theme in list("themes") {
            let theme = app_eyes::parse_theme(&theme)?;
            if !themes.contains(&theme) {
                themes.push(theme);
            }
        }
        // A native app is checked as it is, unless sizes or themes are asked for.
        let asked = (!sizes.is_empty(), !themes.is_empty());
        if sizes.is_empty() {
            let view = eyes.view();
            sizes = if native {
                vec![(view.width, view.height)]
            } else {
                vec![(1920, 1080), (1100, 720)]
            };
        }
        if themes.is_empty() {
            themes = if native {
                vec![eyes.apply_view().await?.theme]
            } else {
                vec![AppTheme::Light, AppTheme::Dark]
            };
        }
        if sizes.len() * themes.len() > 12 {
            return Err("At most 12 shots at a time: fewer sizes or one theme.".into());
        }
        let selector = args["selector"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let folder = self.eyes_folder()?;
        let (shots, findings) = eyes
            .check_asked(&sizes, &themes, selector, &folder, asked)
            .await?;
        let (url, _) = eyes.where_now().await?;
        Ok(ToolResult::UiCheck {
            url,
            shots,
            findings,
            target: eyes.target().await,
        })
    }
}
