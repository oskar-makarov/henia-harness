//! The embedded browser: Chrome or Edge as installed (or a Chromium the user asked Henia to
//! download), driven over the Chrome DevTools Protocol. Its profile lives in the data
//! folder. Frames go to the UI; the user's clicks and typing come back. Only the user
//! signs in: the agent never types into a password field.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use henia_protocol::{BrowserControl, BrowserInput, BrowserSite, BrowserStatus, Event};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{protocol::WebSocketConfig, Message};
use tokio_util::sync::CancellationToken;

use crate::agents::SearchPath;
use crate::app::Shared;
use crate::lock;
use crate::store::Store;

const SITES: &str = "browser_sites";
const CALL_TIMEOUT: Duration = Duration::from_secs(30);

// A 48 MiB Office packet is JSON-escaped twice on its way through a CDP binding.
const CDP_MESSAGE_LIMIT: usize = 256 << 20;

fn cdp_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_frame_size(Some(CDP_MESSAGE_LIMIT))
        .max_message_size(Some(CDP_MESSAGE_LIMIT))
}

type CdpEvent = Arc<dyn Fn(&Cdp, &str, &Value) + Send + Sync>;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

// Remove an unanswered call on timeout or caller cancellation as well as on reply.
struct PendingCall {
    id: u64,
    pending: Pending,
}

impl Drop for PendingCall {
    fn drop(&mut self) {
        lock(&self.pending).remove(&self.id);
    }
}

/// A DevTools Protocol connection to one page.
pub(crate) struct Cdp {
    url: String,
    on_event: CdpEvent,
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next: AtomicU64,
    /// The DevTools connection ended: the browser is gone.
    pub(crate) closed: std::sync::atomic::AtomicBool,
}

impl Cdp {
    pub(crate) async fn connect(
        url: &str,
        on_event: impl Fn(&Cdp, &str, &Value) + Send + Sync + 'static,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with(url, Arc::new(on_event)).await
    }

    /// Attach to the same target. Reconnecting DevTools must never close or navigate it.
    pub(crate) async fn reconnect(&self) -> Result<Arc<Self>, String> {
        Self::connect_with(&self.url, self.on_event.clone()).await
    }

    async fn connect_with(url: &str, on_event: CdpEvent) -> Result<Arc<Self>, String> {
        let (socket, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async_with_config(url, Some(cdp_config()), false),
        )
        .await
        .map_err(|_| "The browser's DevTools connection timed out.".to_string())?
        .map_err(|_| "Cannot reach the browser's DevTools connection.".to_string())?;
        let (mut sink, mut stream) = socket.split();
        let (out, mut outgoing) = mpsc::unbounded_channel::<String>();
        let cdp = Arc::new(Self {
            url: url.into(),
            on_event,
            out,
            pending: Pending::default(),
            next: AtomicU64::new(1),
            closed: std::sync::atomic::AtomicBool::new(false),
        });
        let stop = CancellationToken::new();
        let writer_stop = stop.clone();
        tokio::spawn(async move {
            loop {
                let text = tokio::select! {
                    text = outgoing.recv() => text,
                    _ = writer_stop.cancelled() => break,
                };
                let Some(text) = text else { break };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            writer_stop.cancel();
        });
        let weak = Arc::downgrade(&cdp);
        tokio::spawn(async move {
            let reason = loop {
                let next = tokio::select! {
                    message = stream.next() => message,
                    _ = stop.cancelled() => break "DevTools writer disconnected.",
                };
                let message = match next {
                    Some(Ok(Message::Close(_))) | None => break "DevTools connection closed.",
                    Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(_))) => {
                        break "DevTools frame or message exceeded its limit."
                    }
                    Some(Err(_)) => break "DevTools transport read failed.",
                    Some(Ok(message)) => message,
                };
                let Message::Text(text) = message else {
                    continue;
                };
                let Ok(value) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                let Some(cdp) = weak.upgrade() else {
                    break "DevTools client dropped.";
                };
                if let Some(id) = value["id"].as_u64() {
                    if let Some(reply) = lock(&cdp.pending).remove(&id) {
                        let result = match value.get("error") {
                            Some(error) => {
                                Err(error["message"].as_str().unwrap_or("error").to_string())
                            }
                            None => Ok(value["result"].clone()),
                        };
                        let _ = reply.send(result);
                    }
                } else if let Some(method) = value["method"].as_str() {
                    (cdp.on_event)(&cdp, method, &value["params"]);
                }
            };
            stop.cancel();
            if let Some(cdp) = weak.upgrade() {
                // The callback runs before closed becomes visible to a new attach.
                (cdp.on_event)(&cdp, "Henia.disconnected", &json!({"reason": reason}));
                cdp.closed.store(true, Ordering::Release);
                for (_, reply) in lock(&cdp.pending).drain() {
                    let _ = reply.send(Err(reason.into()));
                }
            }
        });
        Ok(cdp)
    }

    pub(crate) fn send(&self, method: &str, params: Value) -> u64 {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let _ = self
            .out
            .send(json!({ "id": id, "method": method, "params": params }).to_string());
        id
    }

    pub(crate) async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.call_within(method, params, CALL_TIMEOUT).await
    }

    async fn call_within(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value, String> {
        let (reply, answer) = oneshot::channel();
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        {
            let mut pending = lock(&self.pending);
            if self.closed.load(Ordering::Acquire) {
                return Err("The browser's DevTools connection closed.".into());
            }
            pending.insert(id, reply);
        }
        let _pending = PendingCall {
            id,
            pending: self.pending.clone(),
        };
        self.out
            .send(json!({ "id": id, "method": method, "params": params }).to_string())
            .map_err(|_| "The browser's DevTools connection closed.".to_string())?;
        tokio::time::timeout(limit, answer)
            .await
            .map_err(|_| format!("The browser did not answer {method}."))?
            .map_err(|_| "The browser's DevTools connection closed.".to_string())?
    }

    /// Evaluates JavaScript in the page and returns its value. Only Henia's own fixed
    /// expressions go here; a selector from the agent goes in JSON-encoded, as a string.
    pub(crate) async fn eval(&self, expression: &str) -> Result<Value, String> {
        self.eval_within(expression, CALL_TIMEOUT).await
    }

    /// `eval` for a script with a longer deadline of its own.
    pub(crate) async fn eval_within(
        &self,
        expression: &str,
        limit: Duration,
    ) -> Result<Value, String> {
        let result = self
            .call_within(
                "Runtime.evaluate",
                json!({ "expression": expression, "returnByValue": true, "awaitPromise": true }),
                limit,
            )
            .await?;
        if let Some(error) = result.get("exceptionDetails") {
            return Err(format!("The page script failed: {}", error["text"]));
        }
        Ok(result["result"]["value"].clone())
    }
}

struct Running {
    child: tokio::process::Child,
    cdp: Arc<Cdp>,
    /// `--user-data-dir=...`: Edge hands its work to a new process and exits at once, so
    /// the browser is found by its profile, not by the pid it was started with.
    profile_arg: String,
}

#[derive(Default)]
pub struct Browser {
    running: tokio::sync::Mutex<Option<Running>>,
    control: Mutex<BrowserControl>,
    url: Arc<Mutex<Option<String>>>,
    /// Held for the whole of a start: two starts at once must not open two browsers.
    starting: tokio::sync::Mutex<()>,
    /// The session whose agent used it last.
    used_by: Mutex<Option<String>>,
}

/// What the page looks like after an action of the agent.
pub struct Page {
    pub url: String,
    pub title: String,
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Where Henia keeps a Chromium the user asked it to download.
fn downloaded(data: &Path) -> PathBuf {
    let dir = data.join("chromium");
    if cfg!(windows) {
        dir.join("chrome-win64").join("chrome.exe")
    } else if cfg!(target_os = "macos") {
        dir.join("chrome-mac-x64")
            .join("Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing")
    } else {
        dir.join("chrome-linux64").join("chrome")
    }
}

/// Chrome or Edge as installed, else the downloaded Chromium.
pub fn find(data: &Path) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if cfg!(windows) {
        for base in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
            if let Some(dir) = std::env::var_os(base).map(PathBuf::from) {
                candidates.push(dir.join("Google/Chrome/Application/chrome.exe"));
                candidates.push(dir.join("Microsoft/Edge/Application/msedge.exe"));
            }
        }
    } else if cfg!(target_os = "macos") {
        candidates.push("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome".into());
        candidates.push("/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge".into());
        candidates.push("/Applications/Chromium.app/Contents/MacOS/Chromium".into());
    } else {
        let path = SearchPath::system();
        for name in [
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
        ] {
            if let Some(found) = path.find(name) {
                candidates.push(found);
            }
        }
    }
    candidates.push(downloaded(data));
    candidates.into_iter().find(|p| p.is_file())
}

/// `https://example.com:8443` for a web address; `None` for anything but http and https.
pub fn origin(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.origin().ascii_serialization())
}

pub fn sites(store: &Store) -> Vec<BrowserSite> {
    let map: HashMap<String, bool> = store.json_setting(SITES).ok().flatten().unwrap_or_default();
    let mut sites: Vec<BrowserSite> = map
        .into_iter()
        .map(|(origin, allowed)| BrowserSite { origin, allowed })
        .collect();
    sites.sort_by(|a, b| a.origin.cmp(&b.origin));
    sites
}

/// `Some(true)` allowed always, `Some(false)` refused always, `None` ask.
pub fn site_rule(store: &Store, origin: &str) -> Option<bool> {
    let map: HashMap<String, bool> = store.json_setting(SITES).ok().flatten().unwrap_or_default();
    map.get(origin).copied()
}

pub fn set_site(store: &Store, origin: &str, allowed: Option<bool>) -> Result<(), String> {
    let mut map: HashMap<String, bool> = store.json_setting(SITES)?.unwrap_or_default();
    match allowed {
        Some(allowed) => map.insert(origin.to_string(), allowed),
        None => map.remove(origin),
    };
    store.set_json_setting(SITES, &map)
}

pub(crate) fn key_code(key: &str) -> Option<(u32, &'static str)> {
    Some(match key {
        "Enter" => (13, "\r"),
        "Tab" => (9, ""),
        "Backspace" => (8, ""),
        "Escape" => (27, ""),
        "Delete" => (46, ""),
        "ArrowLeft" => (37, ""),
        "ArrowUp" => (38, ""),
        "ArrowRight" => (39, ""),
        "ArrowDown" => (40, ""),
        _ => return None,
    })
}

/// Starts a headless browser on `profile`, after any browser left on it. Returns the
/// child, its DevTools port and the `--user-data-dir=` argument that finds all its
/// processes. Nothing is left running when it fails.
pub(crate) async fn launch(
    exe: &Path,
    profile: &Path,
    label: &str,
    extra: &[&str],
) -> Result<(tokio::process::Child, u16, String), String> {
    std::fs::create_dir_all(profile).map_err(|e| e.to_string())?;
    let port_file = profile.join("DevToolsActivePort");
    let _ = std::fs::remove_file(&port_file);
    // One browser on this profile: one left from before goes first.
    let profile_arg = format!("--user-data-dir={}", profile.display());
    stop_profile(&profile_arg).await;
    let mut command = tokio::process::Command::new(exe);
    crate::process::hide_window(&mut command);
    command
        .arg("--headless=new")
        .arg("--remote-debugging-port=0")
        .arg(&profile_arg)
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--window-size=1280,800",
        ])
        .args(extra)
        .arg("about:blank")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    let child = crate::process::spawn(&mut command, henia_protocol::ProcessKind::Browser, label)
        .map_err(|e| format!("Cannot start {}: {e}", exe.display()))?;
    let mut port = None;
    for _ in 0..150 {
        if let Ok(text) = std::fs::read_to_string(&port_file) {
            port = text
                .lines()
                .next()
                .and_then(|l| l.trim().parse::<u16>().ok());
            if port.is_some() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    match port {
        Some(port) => Ok((child, port, profile_arg)),
        None => {
            stop_profile(&profile_arg).await;
            Err("The browser did not open its DevTools port.".into())
        }
    }
}

/// Stops every process of the browser on a profile: the main one alone can leave the
/// rest behind.
pub(crate) async fn stop_profile(profile_arg: &str) {
    let arg = profile_arg.to_string();
    let _ = tokio::task::spawn_blocking(move || crate::process::stop_with_arg(&arg)).await;
}

/// The DevTools targets of a browser or an app on `port`.
pub(crate) async fn targets(port: u16) -> Result<Value, String> {
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    client
        .get(format!("http://127.0.0.1:{port}/json/list"))
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())
}

/// The DevTools socket of the first page on `port`.
pub(crate) async fn page_socket(port: u16) -> Result<String, String> {
    let targets = targets(port).await?;
    targets
        .as_array()
        .and_then(|t| {
            t.iter().find(|t| {
                t["type"] == "page"
                    && !t["url"]
                        .as_str()
                        .unwrap_or_default()
                        .starts_with("devtools://")
            })
        })
        .and_then(|t| t["webSocketDebuggerUrl"].as_str())
        .map(str::to_string)
        .ok_or_else(|| "The browser has no page.".to_string())
}

/// Whether the focused field takes a password, which only the user types. Follows the
/// focus into shadow roots and same-origin frames. A frame it cannot look into (another
/// site's) counts as secret.
pub(crate) async fn focus_is_secret(cdp: &Cdp) -> Result<bool, String> {
    const FOCUS: &str = "(() => { try { let e = document.activeElement; \
        for (let i = 0; i < 32 && e; i++) { \
          if (e.shadowRoot && e.shadowRoot.activeElement) { e = e.shadowRoot.activeElement; continue; } \
          if (e.tagName === 'IFRAME' || e.tagName === 'FRAME') { \
            const d = e.contentDocument; if (!d) return true; e = d.activeElement; continue; } \
          break; } \
        if (e && e.tagName && e.tagName.includes('-')) return true; \
        return !!e && (e.type === 'password' || /password|one-time-code/.test(e.autocomplete || '')); \
        } catch (_) { return true; } })()";
    Ok(cdp.eval(FOCUS).await?.as_bool().unwrap_or(true))
}

impl Browser {
    pub fn control(&self) -> BrowserControl {
        *lock(&self.control)
    }

    pub fn set_control(&self, control: BrowserControl) {
        *lock(&self.control) = control;
    }

    pub async fn status(&self, data: &Path) -> BrowserStatus {
        BrowserStatus {
            running: self.running.lock().await.is_some(),
            executable: find(data).map(|p| p.display().to_string()),
            url: lock(&self.url).clone(),
            control: self.control(),
        }
    }

    pub(crate) async fn cdp(&self) -> Result<Arc<Cdp>, String> {
        let mut running = self.running.lock().await;
        if let Some(r) = running.as_mut() {
            if !r.cdp.closed.load(Ordering::Acquire) {
                return Ok(r.cdp.clone());
            }
            *running = None;
        }
        Err("The browser is not running.".into())
    }

    /// Starts the browser if it is not running, with its profile in the data folder.
    pub(crate) async fn start(&self, shared: &Arc<Shared>) -> Result<(), String> {
        self.start_in_profile(shared, &shared.data_dir.join("browser-profile"))
            .await
    }

    pub(crate) async fn start_in_profile(
        &self,
        shared: &Arc<Shared>,
        profile: &Path,
    ) -> Result<(), String> {
        let _starting = self.starting.lock().await;
        if self.cdp().await.is_ok() {
            return Ok(());
        }
        let exe = find(&shared.data_dir).ok_or(
            "Neither Chrome nor Edge is installed. Henia can download Chromium if you ask it to.",
        )?;
        let (child, port, profile_arg) = launch(&exe, profile, "browser", &[]).await?;
        let page_url = match page_socket(port).await {
            Ok(url) => url,
            Err(error) => {
                stop_profile(&profile_arg).await;
                return Err(error);
            }
        };
        let publish_frames = std::ptr::eq(self, &shared.browser);
        let events = shared.events.clone();
        let url = self.url.clone();
        let cdp = Cdp::connect(&page_url, move |cdp, method, params| match method {
            "Page.screencastFrame" => {
                cdp.send(
                    "Page.screencastFrameAck",
                    json!({ "sessionId": params["sessionId"] }),
                );
                if !publish_frames {
                    return;
                }
                let _ = events.send((
                    String::new(),
                    Event::BrowserFrame {
                        frame: params["data"].as_str().unwrap_or_default().to_string(),
                        width: params["metadata"]["deviceWidth"].as_f64().unwrap_or(0.0) as u32,
                        height: params["metadata"]["deviceHeight"].as_f64().unwrap_or(0.0) as u32,
                    },
                ));
            }
            "Page.frameNavigated" if params["frame"].get("parentId").is_none() => {
                *lock(&url) = params["frame"]["url"].as_str().map(str::to_string);
            }
            _ => {}
        })
        .await?;
        cdp.call("Page.enable", json!({})).await?;
        cdp.call("Runtime.enable", json!({})).await?;
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            viewport_params(1280, 800)?,
        )
        .await?;
        if publish_frames {
            cdp.call(
                "Page.startScreencast",
                json!({ "format": "jpeg", "quality": 80 }),
            )
            .await?;
        }
        let (started, arg) = (child.id(), profile_arg.clone());
        let _ = tokio::task::spawn_blocking(move || {
            crate::process::adopt(
                started,
                &arg,
                henia_protocol::ProcessKind::Browser,
                "browser",
            )
        })
        .await;
        *self.running.lock().await = Some(Running {
            child,
            cdp,
            profile_arg,
        });
        Ok(())
    }

    /// Notes the session whose agent works in the browser now.
    pub(crate) fn used_by(&self, session_id: &str) {
        *lock(&self.used_by) = Some(session_id.to_string());
    }

    /// The session whose agent used the browser last, while it is open.
    pub(crate) fn user(&self) -> Option<String> {
        lock(&self.used_by).clone()
    }

    pub async fn stop(&self) {
        *lock(&self.used_by) = None;
        if let Some(mut running) = self.running.lock().await.take() {
            // Every process on the profile: the main one alone can leave the rest behind.
            let arg = running.profile_arg.clone();
            let _ = tokio::task::spawn_blocking(move || crate::process::stop_with_arg(&arg)).await;
            let _ = running.child.kill().await;
        }
        *lock(&self.url) = None;
    }

    pub(crate) async fn wait_loaded(cdp: &Cdp) {
        for _ in 0..150 {
            if cdp
                .eval("document.readyState")
                .await
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .as_deref()
                == Some("complete")
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    pub async fn navigate(&self, url: &str) -> Result<(), String> {
        let cdp = self.cdp().await?;
        let result = cdp.call("Page.navigate", json!({ "url": url })).await?;
        if let Some(error) = result["errorText"].as_str() {
            return Err(format!("Cannot open {url}: {error}"));
        }
        Self::wait_loaded(&cdp).await;
        *lock(&self.url) = Some(url.to_string());
        Ok(())
    }

    /// The page's address as the browser has it now.
    pub async fn current_url(&self) -> Result<String, String> {
        let cdp = self.cdp().await?;
        Ok(cdp
            .eval("location.href")
            .await?
            .as_str()
            .unwrap_or_default()
            .to_string())
    }

    pub async fn click(&self, x: f64, y: f64) -> Result<(), String> {
        let cdp = self.cdp().await?;
        for kind in ["mouseMoved", "mousePressed", "mouseReleased"] {
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }),
            )
            .await?;
        }
        Self::wait_loaded(&cdp).await;
        Ok(())
    }

    /// The middle of the first element matching `selector`.
    pub async fn locate(&self, selector: &str) -> Result<(f64, f64), String> {
        let cdp = self.cdp().await?;
        let expression = format!(
            "(() => {{ const e = document.querySelector({}); if (!e) return null; e.scrollIntoView({{block: 'center'}}); const r = e.getBoundingClientRect(); return [r.x + r.width / 2, r.y + r.height / 2]; }})()",
            serde_json::to_string(selector).unwrap_or_default()
        );
        let point = cdp.eval(&expression).await?;
        match (point[0].as_f64(), point[1].as_f64()) {
            (Some(x), Some(y)) => Ok((x, y)),
            _ => Err(format!("Nothing on the page matches `{selector}`.")),
        }
    }

    /// Whether the focused field takes a password, which only the user types.
    pub async fn focus_is_secret(&self) -> Result<bool, String> {
        let cdp = self.cdp().await?;
        focus_is_secret(&cdp).await
    }

    pub async fn type_text(&self, text: &str) -> Result<(), String> {
        let cdp = self.cdp().await?;
        cdp.call("Input.insertText", json!({ "text": text }))
            .await?;
        Ok(())
    }

    pub async fn key(&self, key: &str) -> Result<(), String> {
        let cdp = self.cdp().await?;
        let (code, text) = key_code(key).ok_or_else(|| format!("Unknown key `{key}`."))?;
        for kind in ["keyDown", "keyUp"] {
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({ "type": kind, "key": key, "code": key, "windowsVirtualKeyCode": code, "text": if kind == "keyDown" { text } else { "" } }),
            )
            .await?;
        }
        Self::wait_loaded(&cdp).await;
        Ok(())
    }

    /// The page's address and text, read together.
    pub async fn read_text(&self) -> Result<(String, String), String> {
        let cdp = self.cdp().await?;
        let read = cdp
            .eval("[location.href, document.body ? document.body.innerText : '']")
            .await?;
        let url = read[0].as_str().unwrap_or_default().to_string();
        let text = read[1].as_str().unwrap_or_default();
        let text = match text.char_indices().nth(20_000) {
            Some((cut, _)) => format!("{}\n[cut at 20000 characters]", &text[..cut]),
            None => text.to_string(),
        };
        Ok((url, text))
    }

    pub async fn set_viewport(&self, width: u32, height: u32) -> Result<(), String> {
        let params = viewport_params(width, height)?;
        self.cdp()
            .await?
            .call("Emulation.setDeviceMetricsOverride", params)
            .await?;
        Ok(())
    }

    pub(crate) async fn capture_review(
        &self,
        directory: &Path,
    ) -> Result<henia_protocol::ReviewScreen, String> {
        if self.control() != BrowserControl::Human {
            return Err("Take control of the browser before adding comments.".into());
        }
        let page = self.page().await?;
        std::fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let path = directory.join(format!("browser-review-{}.png", crate::new_id()));
        std::fs::write(&path, &page.png).map_err(|e| e.to_string())?;
        Ok(henia_protocol::ReviewScreen {
            frame_path: path.display().to_string(),
            url: page.url,
            title: page.title,
            width: page.width,
            height: page.height,
            targets: Vec::new(),
        })
    }

    pub async fn page(&self) -> Result<Page, String> {
        let cdp = self.cdp().await?;
        let shot = cdp
            .call(
                "Page.captureScreenshot",
                json!({ "format": "png", "captureBeyondViewport": false }),
            )
            .await?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(shot["data"].as_str().unwrap_or_default())
            .map_err(|e| e.to_string())?;
        let info = cdp
            .eval("[location.href, document.title, innerWidth, innerHeight]")
            .await?;
        Ok(Page {
            url: info[0].as_str().unwrap_or_default().to_string(),
            title: info[1].as_str().unwrap_or_default().to_string(),
            width: info[2].as_u64().unwrap_or(0) as u32,
            height: info[3].as_u64().unwrap_or(0) as u32,
            png,
        })
    }

    /// The user's own input from the UI. It needs no permission: the user is acting.
    pub async fn input(&self, input: BrowserInput) -> Result<(), String> {
        match input {
            BrowserInput::Navigate { url } => {
                let url = if url.contains("://") {
                    url
                } else {
                    format!("https://{url}")
                };
                self.navigate(&url).await
            }
            BrowserInput::Click { x, y } => self.click(x, y).await,
            BrowserInput::Scroll { x, y, delta_y } => {
                let cdp = self.cdp().await?;
                cdp.call(
                    "Input.dispatchMouseEvent",
                    json!({ "type": "mouseWheel", "x": x, "y": y, "deltaX": 0, "deltaY": delta_y }),
                )
                .await
                .map(|_| ())
            }
            BrowserInput::Text { text } => self.type_text(&text).await,
            BrowserInput::Key { key } => self.key(&key).await,
            BrowserInput::Back => {
                let cdp = self.cdp().await?;
                cdp.eval("history.back()").await.map(|_| ())
            }
            BrowserInput::Reload => {
                let cdp = self.cdp().await?;
                cdp.call("Page.reload", json!({})).await.map(|_| ())
            }
        }
    }
}

/// The Chrome for Testing build for this computer, from its official list.
fn platform() -> &'static str {
    if cfg!(windows) {
        "win64"
    } else if cfg!(target_os = "macos") {
        "mac-x64"
    } else {
        "linux64"
    }
}

/// Downloads Chromium (Chrome for Testing, stable) into the data folder. Only on the user's
/// explicit action.
pub async fn download(data: &Path) -> Result<PathBuf, String> {
    let client = reqwest::Client::new();
    let list: Value = client
        .get("https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let url = list["channels"]["Stable"]["downloads"]["chrome"]
        .as_array()
        .and_then(|d| d.iter().find(|d| d["platform"] == platform()))
        .and_then(|d| d["url"].as_str())
        .ok_or("No Chromium build for this computer.")?
        .to_string();
    let bytes = client
        .get(&url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .bytes()
        .await
        .map_err(|e| e.to_string())?;
    let dir = data.join("chromium");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let archive = dir.join("chromium.zip");
    std::fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
    // tar reads zip files on Windows 10 and later and on macOS; Linux has unzip.
    let status = if cfg!(target_os = "linux") {
        let mut command = tokio::process::Command::new("unzip");
        crate::process::hide_window(&mut command);
        command
            .args(["-o", "-q"])
            .arg(&archive)
            .arg("-d")
            .arg(&dir)
            .status()
            .await
    } else {
        let mut command = tokio::process::Command::new("tar");
        crate::process::hide_window(&mut command);
        command
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&dir)
            .status()
            .await
    }
    .map_err(|e| format!("Cannot unpack Chromium: {e}"))?;
    let _ = std::fs::remove_file(&archive);
    if !status.success() {
        return Err("Cannot unpack Chromium.".into());
    }
    let exe = downloaded(data);
    exe.is_file()
        .then_some(exe)
        .ok_or_else(|| "Chromium was unpacked but its program is missing.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origins_and_site_rules() {
        assert_eq!(
            origin("https://Example.com/a?b").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin("http://localhost:8080/").as_deref(),
            Some("http://localhost:8080")
        );
        for refused in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,x",
            "chrome://settings",
            "nonsense",
        ] {
            assert_eq!(origin(refused), None, "{refused}");
        }
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        assert_eq!(site_rule(&store, "https://a.com"), None);
        set_site(&store, "https://a.com", Some(true)).unwrap();
        set_site(&store, "https://b.com", Some(false)).unwrap();
        assert_eq!(site_rule(&store, "https://a.com"), Some(true));
        assert_eq!(sites(&store).len(), 2);
        set_site(&store, "https://a.com", None).unwrap();
        assert_eq!(site_rule(&store, "https://a.com"), None);
    }
}

fn viewport_params(width: u32, height: u32) -> Result<Value, String> {
    if !(1..=3840).contains(&width) || !(1..=2160).contains(&height) {
        return Err("Viewport must be between 1x1 and 3840x2160.".into());
    }
    Ok(json!({ "width": width, "height": height, "deviceScaleFactor": 1, "mobile": false }))
}

#[cfg(test)]
mod viewport_tests {
    use super::*;

    #[test]
    fn viewport_uses_css_pixels_and_rejects_zero_or_excessive_sizes() {
        let params = viewport_params(390, 844).unwrap();
        assert_eq!(params["width"], 390);
        assert_eq!(params["height"], 844);
        assert_eq!(params["deviceScaleFactor"], 1);
        assert_eq!(params["mobile"], false);
        for (w, h) in [(0, 800), (1280, 0), (3841, 800), (1280, 2161)] {
            assert!(viewport_params(w, h).is_err());
        }
    }
}

#[cfg(test)]
mod cdp_transport_tests {
    use super::*;

    #[test]
    fn cdp_budget_covers_twice_escaped_office_packets() {
        let config = cdp_config();
        assert!(config.max_frame_size.unwrap() >= 4 * (48 << 20) + 4096);
        assert!(config.max_message_size.unwrap() >= config.max_frame_size.unwrap());
    }

    #[tokio::test]
    async fn a_binding_frame_over_sixteen_mib_does_not_drop_the_following_reply() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let bytes = (16 << 20) + 1;
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket
                .send(Message::Text(
                    json!({
                        "method":"Runtime.bindingCalled", "params":{"payload":"x".repeat(bytes)}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            let Message::Text(request) = socket.next().await.unwrap().unwrap() else {
                panic!("expected CDP call")
            };
            let request: Value = serde_json::from_str(&request).unwrap();
            socket
                .send(Message::Text(
                    json!({
                        "id":request["id"], "result":{"value":"history received"}
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
        });
        let (seen, mut frames) = mpsc::unbounded_channel();
        let cdp = Cdp::connect(&url, move |_, method, params| {
            if method == "Runtime.bindingCalled" {
                let _ = seen.send(params["payload"].as_str().unwrap().len());
            }
        })
        .await
        .unwrap();
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            cdp.call("Runtime.evaluate", json!({})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result["value"], "history received");
        assert_eq!(frames.recv().await, Some(bytes));
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn stalled_devtools_handshake_has_a_deadline() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (_socket, _) = listener.accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        let started = std::time::Instant::now();
        let result = Cdp::connect(&url, |_, _, _| {}).await;
        peer.abort();
        let _ = peer.await;
        assert!(matches!(result, Err(error) if error.contains("timed out")));
        assert!(started.elapsed() < Duration::from_secs(7));
    }

    #[tokio::test]
    async fn disconnect_reports_loss_and_fails_pending_calls_without_waiting_for_timeout() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.next().await.unwrap().unwrap();
            socket.close(None).await.unwrap();
        });
        let (lost, mut losses) = mpsc::unbounded_channel();
        let cdp = Cdp::connect(&url, move |_, method, params| {
            if method == "Henia.disconnected" {
                let _ = lost.send(params["reason"].as_str().unwrap().to_string());
            }
        })
        .await
        .unwrap();
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            cdp.call("Runtime.evaluate", json!({})),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(error.contains("DevTools"));
        assert!(cdp.closed.load(Ordering::Acquire));
        assert!(lock(&cdp.pending).is_empty());
        assert!(losses.recv().await.unwrap().contains("DevTools"));
        assert!(cdp.call("Runtime.evaluate", json!({})).await.is_err());
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn cancelling_a_call_removes_its_pending_entry() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let (received, requested) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let peer = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.next().await.unwrap().unwrap();
            let _ = received.send(());
            let _ = released.await;
        });
        let cdp = Cdp::connect(&url, |_, _, _| {}).await.unwrap();
        let client = cdp.clone();
        let call = tokio::spawn(async move { client.call("Runtime.evaluate", json!({})).await });
        tokio::time::timeout(Duration::from_secs(5), requested)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(lock(&cdp.pending).len(), 1);
        call.abort();
        let _ = call.await;
        assert!(lock(&cdp.pending).is_empty());
        let _ = release.send(());
        peer.await.unwrap();
    }
}
