//! What the open app logs while the eyes are attached: console errors and warnings with
//! their stack and source, uncaught exceptions, failed requests (status 400 or more, CORS,
//! no answer) and slow ones. The DevTools events of the app's page come in through the
//! eyes' connection.
//!
//! No request or response body is ever read: post data is turned off, bodies are never
//! asked for, and the events that carry raw cookies are not used. Response headers are
//! kept for failed and slow requests only, without cookies and authorization; the
//! secrets the user keeps in Henia are taken out of them, out of the address and out of
//! every message before anything reaches the model or the screen.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use henia_protocol::{AppLogEntry, AppLogHeader, AppLogKind, AppLogLevel, Event, ToolResult};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::browser::Cdp;
use crate::lock;

pub const NAME: &str = "app_logs";
/// Entries kept, oldest dropped first.
const KEEP: usize = 500;
/// A request slower than this is reported.
pub const SLOW_MS: u64 = 2000;
/// Requests in flight kept track of, at most.
const IN_FLIGHT: usize = 2000;
const MAX_TEXT: usize = 2000;
const MAX_STACK: usize = 3000;

/// Headers never kept, whatever their value.
const DROPPED: [&str; 6] = [
    "cookie",
    "set-cookie",
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-auth-token",
];
/// Query parameters whose value is taken out of an address.
const SECRET_PARAMS: [&str; 12] = [
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "key",
    "api_key",
    "apikey",
    "secret",
    "password",
    "signature",
    "sig",
    "code",
];

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn cut(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}...", &text[..at]),
        None => text.to_string(),
    }
}

/// The address with the values of secret-looking query parameters and any user info
/// taken out.
pub fn clean_url(url: &str) -> String {
    let (head, fragment) = match url.split_once('#') {
        Some((h, f)) => (h, Some(f)),
        None => (url, None),
    };
    let (base, query) = match head.split_once('?') {
        Some((b, q)) => (b.to_string(), Some(q)),
        None => (head.to_string(), None),
    };
    // user:password@host
    let base = match base.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            match authority.rsplit_once('@') {
                Some((_, host)) => format!("{scheme}://***@{host}{path}"),
                None => base.clone(),
            }
        }
        None => base,
    };
    let mut out = base;
    if let Some(query) = query {
        let parts: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, _))
                    if SECRET_PARAMS
                        .iter()
                        .any(|s| name.to_ascii_lowercase() == *s) =>
                {
                    format!("{name}=***")
                }
                _ => pair.to_string(),
            })
            .collect();
        out.push('?');
        out.push_str(&parts.join("&"));
    }
    if let Some(fragment) = fragment {
        // A fragment can carry an OAuth token: kept only when it looks like a route.
        if fragment.contains("token=") || fragment.contains("code=") {
            out.push_str("#***");
        } else {
            out.push('#');
            out.push_str(fragment);
        }
    }
    out
}

/// Response headers without cookies and authorization, at most a few dozen.
pub fn clean_headers(headers: &Value) -> Vec<AppLogHeader> {
    let Some(map) = headers.as_object() else {
        return Vec::new();
    };
    let mut out: Vec<AppLogHeader> = map
        .iter()
        .filter(|(name, _)| !DROPPED.contains(&name.to_ascii_lowercase().as_str()))
        .map(|(name, value)| AppLogHeader {
            name: name.to_ascii_lowercase(),
            value: cut(value.as_str().unwrap_or_default(), 300),
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.truncate(40);
    out
}

/// The stack of an exception or a console call: `at fn (file:line:col)` per frame.
fn stack_text(trace: &Value) -> Option<String> {
    let frames = trace["callFrames"].as_array()?;
    if frames.is_empty() {
        return None;
    }
    let lines: Vec<String> = frames
        .iter()
        .take(20)
        .map(|f| {
            let name = f["functionName"].as_str().filter(|n| !n.is_empty());
            format!(
                "at {} ({}:{}:{})",
                name.unwrap_or("<anonymous>"),
                clean_url(f["url"].as_str().unwrap_or_default()),
                f["lineNumber"].as_u64().unwrap_or(0) + 1,
                f["columnNumber"].as_u64().unwrap_or(0) + 1
            )
        })
        .collect();
    Some(cut(&lines.join("\n"), MAX_STACK))
}

fn source_of(url: &str, line: Option<u64>, column: Option<u64>) -> Option<String> {
    if url.is_empty() {
        return None;
    }
    let mut out = clean_url(url);
    if let Some(line) = line {
        out.push_str(&format!(":{}", line + 1));
        if let Some(column) = column {
            out.push_str(&format!(":{}", column + 1));
        }
    }
    Some(out)
}

/// The first frame of a stack as `file:line:col`.
fn top_frame(trace: &Value) -> Option<String> {
    let f = trace["callFrames"].as_array()?.first()?;
    source_of(
        f["url"].as_str().unwrap_or_default(),
        f["lineNumber"].as_u64(),
        f["columnNumber"].as_u64(),
    )
}

/// A console argument as text, the way the console shows it.
fn arg_text(arg: &Value) -> String {
    if let Some(value) = arg.get("value") {
        return match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
    }
    arg["description"]
        .as_str()
        .or_else(|| arg["unserializableValue"].as_str())
        .or_else(|| arg["type"].as_str())
        .unwrap_or_default()
        .to_string()
}

struct Request {
    url: String,
    method: String,
    started: u64,
    /// The time CDP gives, in seconds, for the duration.
    stamp: f64,
    status: Option<u16>,
    headers: Vec<AppLogHeader>,
    /// Fetch and XHR as opposed to images, scripts and the page.
    kind: String,
}

#[derive(Default)]
struct Inner {
    entries: VecDeque<AppLogEntry>,
    requests: HashMap<String, Request>,
    next: u64,
    /// Entries up to this id were looked at.
    seen: u64,
    /// The session that opened the app gets the badge.
    owner: Option<String>,
    url: Option<String>,
    events: Option<broadcast::Sender<(String, Event)>>,
    last_told: (u32, u32),
}

/// The log of the open app.
#[derive(Default)]
pub struct Logs {
    inner: Mutex<Inner>,
}

impl Logs {
    /// Where badge updates go.
    pub fn set_events(&self, events: broadcast::Sender<(String, Event)>) {
        lock(&self.inner).events = Some(events);
    }

    /// A new app: the old one's entries go.
    pub fn reset(&self) {
        let mut inner = lock(&self.inner);
        inner.entries.clear();
        inner.requests.clear();
        inner.seen = inner.next;
        inner.last_told = (0, 0);
        inner.url = None;
        // Until the session that opens it is known, nobody gets the badge.
        inner.owner = None;
    }

    /// The session that opened the app gets the badge, with what was logged while it loaded.
    pub fn set_owner(&self, session: Option<&str>, url: Option<String>) {
        {
            let mut inner = lock(&self.inner);
            inner.owner = session.map(str::to_string);
            inner.url = url;
            inner.last_told = (0, 0);
        }
        self.tell();
    }

    /// The DevTools event handler of the app's page.
    pub(crate) fn listener(
        self: &Arc<Self>,
    ) -> impl Fn(&Cdp, &str, &Value) + Send + Sync + 'static {
        let logs = self.clone();
        move |_, method, params| logs.on_event(method, params)
    }

    /// Turns on what the log needs on a page connection. Post data is never sent along.
    pub(crate) async fn enable(cdp: &Cdp) {
        let _ = cdp.call("Log.enable", json!({})).await;
        let _ = cdp
            .call(
                "Network.enable",
                json!({ "maxPostDataSize": 0, "maxResourceBufferSize": 0, "maxTotalBufferSize": 0 }),
            )
            .await;
    }

    fn push(&self, mut entry: AppLogEntry) {
        let mut inner = lock(&self.inner);
        // The same message again right after counts once.
        if let Some(last) = inner.entries.back_mut() {
            if last.kind == entry.kind
                && last.level == entry.level
                && last.text == entry.text
                && last.source == entry.source
                && last.url == entry.url
                && last.status == entry.status
            {
                last.count += 1;
                last.at = entry.at;
                drop(inner);
                self.tell();
                return;
            }
        }
        inner.next += 1;
        entry.id = inner.next;
        inner.entries.push_back(entry);
        while inner.entries.len() > KEEP {
            inner.entries.pop_front();
        }
        drop(inner);
        self.tell();
    }

    /// Errors and warnings nobody looked at yet.
    pub fn unseen(&self) -> (u32, u32) {
        let inner = lock(&self.inner);
        let fresh = inner.entries.iter().filter(|e| e.id > inner.seen);
        fresh.fold((0, 0), |(e, w), x| match x.level {
            AppLogLevel::Error => (e + 1, w),
            AppLogLevel::Warning => (e, w + 1),
        })
    }

    fn tell(&self) {
        let (errors, warnings) = self.unseen();
        let mut inner = lock(&self.inner);
        if inner.last_told == (errors, warnings) {
            return;
        }
        inner.last_told = (errors, warnings);
        if let (Some(events), Some(owner)) = (&inner.events, &inner.owner) {
            let _ = events.send((
                owner.clone(),
                Event::AppLogsUpdated {
                    errors,
                    warnings,
                    url: inner.url.clone(),
                },
            ));
        }
    }

    pub fn mark_seen(&self) {
        {
            let mut inner = lock(&self.inner);
            inner.seen = inner.next;
        }
        self.tell();
    }

    pub fn url(&self) -> Option<String> {
        lock(&self.inner).url.clone()
    }

    /// The entries that match, oldest first, and how many matched before the limit.
    pub fn read(&self, filter: &Filter) -> (Vec<AppLogEntry>, u32) {
        let inner = lock(&self.inner);
        let since = match filter.since {
            Since::All => 0,
            Since::At(at) => at,
            Since::Unseen => 0,
        };
        let matching: Vec<AppLogEntry> = inner
            .entries
            .iter()
            .filter(|e| match filter.since {
                Since::Unseen => e.id > inner.seen,
                _ => e.at >= since,
            })
            .filter(|e| filter.errors_only.then_some(e.level == AppLogLevel::Error) != Some(false))
            .filter(|e| filter.kind.is_none_or(|k| k == e.kind))
            .filter(|e| {
                filter.url.as_deref().is_none_or(|u| {
                    let u = u.to_ascii_lowercase();
                    [e.url.as_deref(), e.source.as_deref()]
                        .into_iter()
                        .flatten()
                        .any(|x| x.to_ascii_lowercase().contains(&u))
                })
            })
            .cloned()
            .collect();
        let total = matching.len() as u32;
        let skip = matching.len().saturating_sub(filter.limit.max(1));
        (matching.into_iter().skip(skip).collect(), total)
    }

    pub fn on_event(&self, method: &str, params: &Value) {
        let now = now_ms();
        let entry = |kind, level, text: String| AppLogEntry {
            id: 0,
            at: now,
            kind,
            level,
            text: cut(&text, MAX_TEXT),
            source: None,
            stack: None,
            url: None,
            method: None,
            status: None,
            duration_ms: None,
            slow: false,
            headers: Vec::new(),
            count: 1,
        };
        match method {
            "Runtime.consoleAPICalled" => {
                let level = match params["type"].as_str() {
                    Some("error") | Some("assert") => AppLogLevel::Error,
                    Some("warning") => AppLogLevel::Warning,
                    _ => return,
                };
                let text: Vec<String> = params["args"]
                    .as_array()
                    .map(|a| a.iter().map(arg_text).collect())
                    .unwrap_or_default();
                let mut e = entry(AppLogKind::Console, level, text.join(" "));
                e.source = top_frame(&params["stackTrace"]);
                e.stack = stack_text(&params["stackTrace"]);
                self.push(e);
            }
            "Runtime.exceptionThrown" => {
                let details = &params["exceptionDetails"];
                let text = details["exception"]["description"]
                    .as_str()
                    .or_else(|| details["text"].as_str())
                    .unwrap_or("Uncaught exception");
                // The description of an Error starts with its message and goes on with the
                // stack: the first line is the message.
                let first = text.lines().next().unwrap_or(text).to_string();
                let mut e = entry(AppLogKind::Exception, AppLogLevel::Error, first);
                e.source = source_of(
                    details["url"].as_str().unwrap_or_default(),
                    details["lineNumber"].as_u64(),
                    details["columnNumber"].as_u64(),
                )
                .or_else(|| top_frame(&details["stackTrace"]));
                e.stack = stack_text(&details["stackTrace"]).or_else(|| {
                    let rest: Vec<&str> = text.lines().skip(1).map(str::trim).collect();
                    (!rest.is_empty()).then(|| cut(&rest.join("\n"), MAX_STACK))
                });
                self.push(e);
            }
            "Log.entryAdded" => {
                let log = &params["entry"];
                let level = match log["level"].as_str() {
                    Some("error") => AppLogLevel::Error,
                    Some("warning") => AppLogLevel::Warning,
                    _ => return,
                };
                // A failed request is reported once, by the network events.
                if log["source"].as_str() == Some("network") && log["networkRequestId"].is_string()
                {
                    return;
                }
                let mut e = entry(
                    AppLogKind::Console,
                    level,
                    log["text"].as_str().unwrap_or_default().to_string(),
                );
                e.source = source_of(
                    log["url"].as_str().unwrap_or_default(),
                    log["lineNumber"].as_u64(),
                    None,
                );
                e.stack = stack_text(&log["stackTrace"]);
                self.push(e);
            }
            "Network.requestWillBeSent" => {
                let mut inner = lock(&self.inner);
                if inner.requests.len() >= IN_FLIGHT {
                    inner.requests.clear();
                }
                let request = &params["request"];
                inner.requests.insert(
                    params["requestId"].as_str().unwrap_or_default().to_string(),
                    Request {
                        url: request["url"].as_str().unwrap_or_default().to_string(),
                        method: request["method"].as_str().unwrap_or("GET").to_string(),
                        started: now,
                        stamp: params["timestamp"].as_f64().unwrap_or(0.0),
                        status: None,
                        headers: Vec::new(),
                        kind: params["type"].as_str().unwrap_or_default().to_string(),
                    },
                );
            }
            "Network.responseReceived" => {
                let mut inner = lock(&self.inner);
                if let Some(r) = inner
                    .requests
                    .get_mut(params["requestId"].as_str().unwrap_or_default())
                {
                    let response = &params["response"];
                    r.status = response["status"].as_u64().map(|s| s as u16);
                    r.headers = clean_headers(&response["headers"]);
                }
            }
            "Network.loadingFinished" | "Network.loadingFailed" => {
                let failed = method == "Network.loadingFailed";
                let Some(r) = lock(&self.inner)
                    .requests
                    .remove(params["requestId"].as_str().unwrap_or_default())
                else {
                    return;
                };
                if r.url.starts_with("data:") || r.url.starts_with("blob:") {
                    return;
                }
                let duration = match params["timestamp"].as_f64() {
                    Some(end) if r.stamp > 0.0 && end >= r.stamp => {
                        ((end - r.stamp) * 1000.0) as u64
                    }
                    _ => now.saturating_sub(r.started),
                };
                let status_bad = r.status.is_some_and(|s| s >= 400);
                let slow = duration >= SLOW_MS && r.kind != "EventSource" && r.kind != "WebSocket";
                if !failed && !status_bad && !slow {
                    return;
                }
                // The user leaving the page cancels what was loading: not a failure.
                if failed && params["canceled"].as_bool() == Some(true) {
                    return;
                }
                let url = clean_url(&r.url);
                let text = if failed {
                    let error = params["errorText"].as_str().unwrap_or("failed");
                    match (
                        params["corsErrorStatus"]["corsError"].as_str(),
                        params["blockedReason"].as_str(),
                    ) {
                        (Some(cors), _) => format!("CORS: {cors} ({error})"),
                        (_, Some(blocked)) => format!("Blocked: {blocked} ({error})"),
                        _ if error.contains("TIMED_OUT") => format!("Timed out ({error})"),
                        _ => error.to_string(),
                    }
                } else if status_bad {
                    format!("HTTP {}", r.status.unwrap_or_default())
                } else {
                    format!("Slow: {duration} ms")
                };
                let level = if failed || r.status.is_some_and(|s| s >= 500) || status_bad {
                    AppLogLevel::Error
                } else {
                    AppLogLevel::Warning
                };
                let mut e = entry(AppLogKind::Network, level, text);
                e.url = Some(url);
                e.method = Some(r.method);
                e.status = r.status;
                e.duration_ms = Some(duration);
                e.slow = slow && !failed && !status_bad;
                e.headers = r.headers;
                self.push(e);
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Since {
    All,
    /// Unix ms.
    At(u64),
    /// What nobody looked at yet.
    Unseen,
}

#[derive(Debug, Clone)]
pub struct Filter {
    pub errors_only: bool,
    pub kind: Option<AppLogKind>,
    pub since: Since,
    pub url: Option<String>,
    pub limit: usize,
}

impl Filter {
    pub fn from_args(args: &Value) -> Result<Self, String> {
        let text = |k: &str| args[k].as_str().map(str::trim).filter(|s| !s.is_empty());
        let errors_only = match text("level").unwrap_or("all") {
            "error" | "errors" => true,
            "warning" | "all" => false,
            other => return Err(format!("`{other}` is not a level: use error or all.")),
        };
        let kind = match text("kind").unwrap_or("all") {
            "all" => None,
            "console" => Some(AppLogKind::Console),
            "exception" | "exceptions" => Some(AppLogKind::Exception),
            "network" => Some(AppLogKind::Network),
            other => {
                return Err(format!(
                    "`{other}` is not a kind: use console, exception, network or all."
                ))
            }
        };
        let since = match (&args["since"], text("since")) {
            (Value::Number(n), _) => Since::At(n.as_u64().unwrap_or(0)),
            (_, Some("last_look")) | (_, Some("unseen")) => Since::Unseen,
            (_, Some("all")) | (_, None) => Since::All,
            (_, Some(other)) => {
                // Seconds ago: `30s`, `5m`.
                let (num, unit) = other.split_at(other.len() - 1);
                let secs = match (num.parse::<u64>(), unit) {
                    (Ok(n), "s") => n,
                    (Ok(n), "m") => n * 60,
                    (Ok(n), "h") => n * 3600,
                    _ => {
                        return Err(format!(
                        "`{other}` is not a time: use 30s, 5m, a Unix ms time, last_look or all."
                    ))
                    }
                };
                Since::At(now_ms().saturating_sub(secs * 1000))
            }
        };
        Ok(Self {
            errors_only,
            kind,
            since,
            url: text("url").map(str::to_string),
            limit: args["limit"].as_u64().unwrap_or(50).clamp(1, 200) as usize,
        })
    }
}

/// What the model reads.
pub fn model_text(result: &ToolResult) -> String {
    let ToolResult::AppLogs {
        url,
        entries,
        total,
    } = result
    else {
        return String::new();
    };
    let mut out = format!(
        "App log{}: {}",
        url.as_deref()
            .map(|u| format!(" of {u}"))
            .unwrap_or_default(),
        match total {
            0 => "nothing matches.".to_string(),
            n if *n as usize > entries.len() =>
                format!("{n} entries, the last {} shown.", entries.len()),
            n => format!("{n} entries."),
        }
    );
    for e in entries {
        let kind = match e.kind {
            AppLogKind::Console => "console",
            AppLogKind::Exception => "exception",
            AppLogKind::Network => "network",
        };
        let level = match e.level {
            AppLogLevel::Error => "error",
            AppLogLevel::Warning => "warning",
        };
        out.push_str(&format!("\n- [{level} {kind}] "));
        if let (Some(method), Some(url)) = (&e.method, &e.url) {
            out.push_str(&format!("{method} {url}: "));
        }
        out.push_str(&e.text);
        if let Some(ms) = e.duration_ms.filter(|_| e.kind == AppLogKind::Network) {
            out.push_str(&format!(" ({ms} ms)"));
        }
        if e.count > 1 {
            out.push_str(&format!(" (x{})", e.count));
        }
        if let Some(source) = &e.source {
            out.push_str(&format!("\n  at {source}"));
        }
        if let Some(stack) = &e.stack {
            for line in stack.lines().take(6) {
                out.push_str(&format!("\n    {line}"));
            }
        }
        if !e.headers.is_empty() {
            let headers: Vec<String> = e
                .headers
                .iter()
                .take(12)
                .map(|h| format!("{}: {}", h.name, h.value))
                .collect();
            out.push_str(&format!("\n  headers: {}", headers.join("; ")));
        }
    }
    out
}

pub fn def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: NAME.into(),
        description: "Read what the open app logged since the eyes attached: console errors and warnings with stack and source, uncaught exceptions, failed requests (status 400 or more, CORS, timeouts) and requests slower than 2 s. `level` error or all, `kind` console, exception, network or all, `since` (30s, 5m, a Unix ms time, last_look or all), `url` (part of the request or source address), `limit` (default 50). Request and response bodies are never collected.".into(),
        parameters: json!({ "type": "object", "properties": {
            "level": { "type": "string", "enum": ["error", "all"] },
            "kind": { "type": "string", "enum": ["console", "exception", "network", "all"] },
            "since": { "type": "string" },
            "url": { "type": "string" },
            "limit": { "type": "integer" }
        } }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logs() -> Logs {
        Logs::default()
    }

    #[test]
    fn console_exceptions_and_requests_are_collected() {
        let l = logs();
        l.on_event(
            "Runtime.consoleAPICalled",
            &json!({ "type": "log", "args": [{ "type": "string", "value": "hello" }] }),
        );
        l.on_event(
            "Runtime.consoleAPICalled",
            &json!({ "type": "error", "args": [{ "type": "string", "value": "boom" }, { "type": "number", "value": 2 }],
                "stackTrace": { "callFrames": [{ "functionName": "go", "url": "http://localhost:5173/src/a.ts", "lineNumber": 9, "columnNumber": 4 }] } }),
        );
        l.on_event(
            "Runtime.exceptionThrown",
            &json!({ "exceptionDetails": { "text": "Uncaught", "url": "http://localhost:5173/src/b.ts", "lineNumber": 1, "columnNumber": 2,
                "exception": { "description": "TypeError: x is undefined\n    at f (b.ts:2:3)" } } }),
        );
        for (id, url, status) in [
            ("1", "http://localhost:5173/api/a", 404),
            ("2", "http://localhost:5173/api/b", 200),
        ] {
            l.on_event("Network.requestWillBeSent", &json!({ "requestId": id, "type": "Fetch", "timestamp": 1.0, "request": { "url": url, "method": "GET" } }));
            l.on_event("Network.responseReceived", &json!({ "requestId": id, "response": { "status": status, "headers": { "Content-Type": "text/plain", "Set-Cookie": "sid=abc", "Authorization": "Bearer t" } } }));
            l.on_event(
                "Network.loadingFinished",
                &json!({ "requestId": id, "timestamp": 1.1 }),
            );
        }
        // Slow, and a CORS failure.
        l.on_event("Network.requestWillBeSent", &json!({ "requestId": "3", "type": "XHR", "timestamp": 1.0, "request": { "url": "http://localhost:5173/slow?token=s3cr3t&q=1", "method": "POST" } }));
        l.on_event(
            "Network.responseReceived",
            &json!({ "requestId": "3", "response": { "status": 200, "headers": {} } }),
        );
        l.on_event(
            "Network.loadingFinished",
            &json!({ "requestId": "3", "timestamp": 3.5 }),
        );
        l.on_event("Network.requestWillBeSent", &json!({ "requestId": "4", "type": "Fetch", "timestamp": 1.0, "request": { "url": "https://api.other.test/x", "method": "GET" } }));
        l.on_event("Network.loadingFailed", &json!({ "requestId": "4", "timestamp": 1.2, "errorText": "net::ERR_FAILED", "corsErrorStatus": { "corsError": "MissingAllowOriginHeader" } }));

        let (all, total) = l.read(&Filter::from_args(&json!({})).unwrap());
        assert_eq!(total, 5, "{all:#?}");
        assert_eq!(all[0].text, "boom 2");
        assert_eq!(
            all[0].source.as_deref(),
            Some("http://localhost:5173/src/a.ts:10:5")
        );
        assert_eq!(all[1].kind, AppLogKind::Exception);
        assert_eq!(all[1].text, "TypeError: x is undefined");
        assert_eq!(all[2].status, Some(404));
        assert_eq!(
            all[2].headers,
            [AppLogHeader {
                name: "content-type".into(),
                value: "text/plain".into()
            }]
        );
        assert!(all[3].slow && all[3].level == AppLogLevel::Warning);
        assert_eq!(
            all[3].url.as_deref(),
            Some("http://localhost:5173/slow?token=***&q=1")
        );
        assert_eq!(all[3].duration_ms, Some(2500));
        assert!(all[4].text.starts_with("CORS: MissingAllowOriginHeader"));

        // Filters.
        let errors = l
            .read(&Filter::from_args(&json!({ "level": "error" })).unwrap())
            .0;
        assert_eq!(errors.len(), 4);
        let network = l
            .read(&Filter::from_args(&json!({ "kind": "network", "url": "api" })).unwrap())
            .0;
        assert_eq!(network.len(), 2);
        let limited = l.read(&Filter::from_args(&json!({ "limit": 2 })).unwrap());
        assert_eq!((limited.0.len(), limited.1), (2, 5));
        assert_eq!(limited.0[1].id, all[4].id, "the newest are kept");
        assert!(Filter::from_args(&json!({ "since": "soon" })).is_err());
        let future = l
            .read(&Filter::from_args(&json!({ "since": now_ms() + 60_000 })).unwrap())
            .0;
        assert!(future.is_empty());
        assert!(model_text(&ToolResult::AppLogs {
            url: None,
            entries: all,
            total
        })
        .contains("GET http://localhost:5173/api/a: HTTP 404"));
    }

    #[test]
    fn badge_counts_until_looked_at() {
        let (tx, mut rx) = broadcast::channel(16);
        let l = logs();
        l.set_events(tx);
        l.set_owner(Some("s1"), Some("http://localhost:5173/".into()));
        let error = json!({ "type": "error", "args": [{ "type": "string", "value": "x" }] });
        l.on_event("Runtime.consoleAPICalled", &error);
        l.on_event("Runtime.consoleAPICalled", &error);
        assert_eq!(l.unseen(), (1, 0), "a repeat folds into one entry");
        let (_, l2) = l.read(&Filter::from_args(&json!({})).unwrap());
        assert_eq!(l2, 1);
        let (session, event) = rx.try_recv().unwrap();
        assert_eq!(session, "s1");
        assert!(matches!(
            event,
            Event::AppLogsUpdated {
                errors: 1,
                warnings: 0,
                ..
            }
        ));
        let unseen = l
            .read(&Filter::from_args(&json!({ "since": "last_look" })).unwrap())
            .0;
        assert_eq!(unseen[0].count, 2);
        l.mark_seen();
        assert_eq!(l.unseen(), (0, 0));
        assert!(matches!(
            rx.try_recv().unwrap().1,
            Event::AppLogsUpdated { errors: 0, .. }
        ));
        assert!(l
            .read(&Filter::from_args(&json!({ "since": "last_look" })).unwrap())
            .0
            .is_empty());
    }

    #[test]
    fn secrets_stay_out_of_addresses_and_headers() {
        assert_eq!(
            clean_url("https://user:pw@h.test/a?api_key=1&x=2&Signature=3#access_token=t"),
            "https://***@h.test/a?api_key=***&x=2&Signature=***#***"
        );
        assert_eq!(
            clean_url("http://h.test/#/settings"),
            "http://h.test/#/settings"
        );
        let headers = clean_headers(
            &json!({ "Cookie": "a", "set-cookie": "b", "AUTHORIZATION": "c", "Proxy-Authorization": "d", "X-Api-Key": "e", "ETag": "f" }),
        );
        assert_eq!(
            headers,
            [AppLogHeader {
                name: "etag".into(),
                value: "f".into()
            }]
        );
        // A value the user keeps in Henia is taken out by the vault's scrubber.
        let scrub = crate::vault::Scrubber::new(&[("DEPLOY".into(), "tok-123456789".into())]);
        let entry = AppLogEntry {
            id: 1,
            at: 0,
            kind: AppLogKind::Network,
            level: AppLogLevel::Error,
            text: "HTTP 500".into(),
            source: None,
            stack: None,
            url: Some("http://h.test/x?q=tok-123456789".into()),
            method: Some("GET".into()),
            status: Some(500),
            duration_ms: Some(3),
            slow: false,
            headers: vec![AppLogHeader {
                name: "x-echo".into(),
                value: "tok-123456789".into(),
            }],
            count: 1,
        };
        let clean = scrub.scrub_json(&entry).unwrap();
        assert!(!serde_json::to_string(&clean)
            .unwrap()
            .contains("tok-123456789"));
    }
}
