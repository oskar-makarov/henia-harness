//! Bounded local metadata only. Handles never wait for disk or the worker.
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const QUEUE: usize = 1024;
const RECORD: usize = 1024;
const FILE_BYTES: u64 = 5 * 1024 * 1024;
const FLUSH: Duration = Duration::from_millis(100);
const FILES: [&str; 4] = [
    "harness.jsonl",
    "harness.1.jsonl",
    "harness.2.jsonl",
    "harness.3.jsonl",
];

macro_rules! choices {
    ($name:ident { $($value:ident),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($value),+ }
    };
}
choices!(UiArea {
    Ui,
    Startup,
    Transport,
    Office
});
choices!(UiAction {
    Start,
    Ready,
    Connect,
    Open,
    Close,
    Request,
    Response,
    Abort,
    Timeout,
    Failure,
    Retry,
    Context,
    Load,
    Stage,
    Click,
    Change,
    Navigation,
    Shutdown,
    Scroll
});
// What moved a feed's scroll position.
choices!(UiReason {
    Wheel,
    Follow,
    Restore,
    Older,
    Unhide,
    Shrink,
    External
});
choices!(UiPhase { Begin, End, State });
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiScope {
    #[default]
    Desktop,
    Office,
    Quick,
}
choices!(UiOperation {
    Other,
    OfficeOpen,
    OfficeRefresh,
    OfficeRuntimeOpen,
    OfficeCoreSend,
    OfficeHistory,
    SessionList,
    SessionRead
});
choices!(UiStage {
    Core,
    Database,
    Sessions,
    Services,
    Server,
    Connect,
    Load,
    Ready
});
choices!(UiCode {
    Ok,
    Error,
    Timeout,
    ConnectionLost,
    Auth,
    Policy,
    Script,
    Io,
    Protocol,
    Aborted,
    Other
});
choices!(UiTarget {
    Button,
    Input,
    Textarea,
    Select,
    Link,
    Other
});

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields, try_from = "UiWire")]
pub struct UiEntry {
    pub area: UiArea,
    pub action: UiAction,
    pub phase: UiPhase,
    pub scope: UiScope,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<UiOperation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub close_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stage: Option<UiStage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<UiCode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<UiTarget>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dropped: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<UiReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_from: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_to: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scroll_height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stick: Option<u8>,
}

// Separate wire type keeps both serde callers and Rust callers on the same validator.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UiWire {
    area: UiArea,
    action: UiAction,
    phase: UiPhase,
    #[serde(default)]
    scope: UiScope,
    operation: Option<UiOperation>,
    request_id: Option<u32>,
    channel: Option<String>,
    space_id: Option<String>,
    connection_id: Option<String>,
    elapsed_ms: Option<u64>,
    bytes: Option<u64>,
    close_code: Option<u16>,
    stage: Option<UiStage>,
    code: Option<UiCode>,
    target: Option<UiTarget>,
    dropped: Option<u32>,
    reason: Option<UiReason>,
    scroll_from: Option<u32>,
    scroll_to: Option<u32>,
    scroll_height: Option<u32>,
    items: Option<u32>,
    stick: Option<u8>,
}

impl TryFrom<UiWire> for UiEntry {
    type Error = &'static str;
    fn try_from(w: UiWire) -> Result<Self, Self::Error> {
        let entry = Self {
            area: w.area,
            action: w.action,
            phase: w.phase,
            scope: w.scope,
            operation: w.operation,
            request_id: w.request_id,
            channel: w.channel,
            space_id: w.space_id,
            connection_id: w.connection_id,
            elapsed_ms: w.elapsed_ms,
            bytes: w.bytes,
            close_code: w.close_code,
            stage: w.stage,
            code: w.code,
            target: w.target,
            dropped: w.dropped,
            reason: w.reason,
            scroll_from: w.scroll_from,
            scroll_to: w.scroll_to,
            scroll_height: w.scroll_height,
            items: w.items,
            stick: w.stick,
        };
        entry.validate()?;
        Ok(entry)
    }
}

fn hex_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}
fn uuid_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
impl UiEntry {
    fn validate(&self) -> Result<(), &'static str> {
        if self.channel.as_deref().is_some_and(|s| !uuid_id(s))
            || self.connection_id.as_deref().is_some_and(|s| !uuid_id(s))
            || self.space_id.as_deref().is_some_and(|s| !hex_id(s))
            || self.elapsed_ms.is_some_and(|n| n > 86_400_000)
            || self.bytes.is_some_and(|n| n > 50_331_648)
            || self.close_code.is_some_and(|n| !(1000..=4999).contains(&n))
            || [self.scroll_from, self.scroll_to, self.scroll_height]
                .into_iter()
                .flatten()
                .any(|n| n > 50_331_648)
            || self.items.is_some_and(|n| n > 1_000_000)
            || self.stick.is_some_and(|n| n > 1)
        {
            return Err("invalid_ui_entry");
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct Record {
    schema: u8,
    ts_ms: u64,
    area: &'static str,
    action: &'static str,
    phase: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    op_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dropped: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ui: Option<UiEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    connection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    context_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    http_status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    close_code: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    os_error: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    process_id: Option<u32>,
}
impl Record {
    fn new(
        area: &'static str,
        action: &'static str,
        phase: &'static str,
        code: Option<&'static str>,
    ) -> Self {
        Self {
            schema: 1,
            ts_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u64::MAX as u128) as u64,
            area,
            action,
            phase,
            code,
            name: None,
            op_id: None,
            session_id: None,
            elapsed_ms: None,
            dropped: None,
            ui: None,
            connection_id: None,
            request_id: None,
            bytes: None,
            context_id: None,
            http_status: None,
            close_code: None,
            os_error: None,
            exit_code: None,
            process_id: None,
        }
    }
}

struct Inner {
    tx: mpsc::SyncSender<Record>,
    stop: AtomicBool,
    failed: AtomicBool,
    dropped: AtomicU64,
    unreported: AtomicU64,
    sequence: AtomicU64,
    active_senders: AtomicU64,
    started: Instant,
    stop_at_ms: AtomicU64,
}
impl Inner {
    fn lose(&self, count: u64) {
        self.dropped.fetch_add(count, Ordering::Relaxed);
        self.unreported.fetch_add(count, Ordering::Relaxed);
    }
    fn stop(&self, timeout: Duration) {
        self.stop_at_ms.store(
            self.started.elapsed().as_millis() as u64 + timeout.as_millis() as u64,
            Ordering::Release,
        );
        self.stop.store(true, Ordering::SeqCst);
    }
    fn expired(&self) -> bool {
        self.stop.load(Ordering::Acquire)
            && self.started.elapsed().as_millis() as u64 >= self.stop_at_ms.load(Ordering::Acquire)
    }
}

#[derive(Clone, Default)]
pub struct Diagnostics {
    inner: Option<Arc<Inner>>,
    context: Option<TraceContext>,
}

#[derive(Clone, Default)]
pub(crate) struct TraceContext {
    connection: Option<String>,
    request: Option<u32>,
    command: Option<u64>,
}
tokio::task_local! { static TRACE: TraceContext; }

pub(crate) async fn trace_wire<F: std::future::Future>(
    connection: String,
    request: u32,
    future: F,
) -> F::Output {
    TRACE
        .scope(
            TraceContext {
                connection: Some(connection),
                request: Some(request),
                command: None,
            },
            future,
        )
        .await
}
pub(crate) async fn trace_command<F: std::future::Future>(
    context: TraceContext,
    future: F,
) -> F::Output {
    TRACE.scope(context, future).await
}

pub(crate) fn known_code(value: &str) -> Option<&'static str> {
    crate::support_diagnostics::schema()["codes"]
        .as_array()?
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find(|code| *code == value)
}
pub(crate) fn error_code(value: &str) -> &'static str {
    let value = value
        .chars()
        .take(1024)
        .collect::<String>()
        .to_ascii_lowercase();
    if value.contains("timed out") || value.contains("timeout") {
        "timeout"
    } else if value.contains("did not connect") {
        "ws_timeout"
    } else if value.contains("runtime connection failed") {
        "ws_error"
    } else if value.contains("runtime connection closed") {
        "ws_closed"
    } else if value.contains("connection changed") || value.contains("channel was closed") {
        "channel_changed"
    } else if value.contains("too many runtime connections") {
        "socket_capacity"
    } else if value.contains("devtools") && value.contains("read") {
        "cdp_transport"
    } else if value.contains("browser closed") || value.contains("devtools connection") {
        "cdp_closed"
    } else if value.contains("permission denied") || value.contains("access is denied") {
        "permission_denied"
    } else if value.contains("not found") || value.contains("no such") {
        "not_found"
    } else if value.contains("index.lock") || value.contains("database is locked") {
        "lock_busy"
    } else if value.contains("dubious ownership") || value.contains("safe.directory") {
        "git_safe_directory"
    } else if value.contains("not a git repository") {
        "git_not_repository"
    } else if value.contains("rules could not be saved") {
        "policy"
    } else {
        "other"
    }
}

pub(crate) struct StepSpan {
    diagnostics: Diagnostics,
    area: &'static str,
    action: &'static str,
    context_id: Option<String>,
    op_id: u64,
    started: Instant,
    finished: bool,
    pub http_status: Option<u16>,
    pub close_code: Option<u16>,
    pub os_error: Option<u32>,
    pub exit_code: Option<u32>,
    pub process_id: Option<u32>,
    pub bytes: Option<u64>,
    pub elapsed_ms: Option<u64>,
}
impl StepSpan {
    fn emit(&self, phase: &'static str, code: &'static str) {
        let mut record = Record::new(self.area, self.action, phase, Some(code));
        record.op_id = Some(self.op_id);
        if let Some(context) = &self.diagnostics.context {
            record.connection_id = context.connection.clone();
            record.request_id = context.request;
        }
        record.context_id = self.context_id.clone();
        record.http_status = self.http_status.filter(|n| (100..=599).contains(n));
        record.close_code = self.close_code.filter(|n| (1000..=4999).contains(n));
        record.os_error = self.os_error;
        record.exit_code = self.exit_code;
        record.process_id = self.process_id.filter(|n| *n != 0);
        record.bytes = self.bytes.map(|n| n.min(268_435_456));
        if phase == "end" || self.elapsed_ms.is_some() {
            record.elapsed_ms = Some(
                self.elapsed_ms
                    .unwrap_or(self.started.elapsed().as_millis().min(86_400_000) as u64)
                    .min(86_400_000),
            );
        }
        self.diagnostics.send(record);
    }
    pub(crate) fn process(&mut self, pid: u32) {
        self.process_id = Some(pid);
        self.emit("state", "running");
    }
    pub(crate) fn state(&mut self, code: &'static str) {
        self.finished = true;
        self.emit("state", code);
    }
    pub(crate) fn finish(&mut self, code: &'static str) {
        self.finished = true;
        self.emit("end", code);
    }
    pub(crate) fn result<T>(&mut self, result: &Result<T, String>) {
        self.finish(match result {
            Ok(_) => "ok",
            Err(e) => error_code(e),
        });
    }
    pub(crate) fn io(&mut self, error: &io::Error) {
        self.os_error = error.raw_os_error().map(|code| code as u32);
        self.finish(match error.kind() {
            io::ErrorKind::PermissionDenied => "permission_denied",
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::TimedOut => "timeout",
            _ => "io",
        });
    }
    pub(crate) fn http_error(&mut self, error: &reqwest::Error) {
        let mut source: &(dyn std::error::Error + 'static) = error;
        loop {
            if let Some(error) = source.downcast_ref::<io::Error>() {
                self.os_error = error.raw_os_error().map(|n| n as u32);
            }
            match source.source() {
                Some(next) => source = next,
                None => break,
            }
        }
        self.http_status = error.status().map(|s| s.as_u16());
        self.finish(if error.is_timeout() {
            "net_timeout"
        } else if error.is_connect() {
            "net_connect"
        } else if error.is_body() {
            "net_body"
        } else if error.is_decode() {
            "net_decode"
        } else {
            "net_request"
        });
    }
}
impl Drop for StepSpan {
    fn drop(&mut self) {
        if !self.finished {
            self.emit("end", "future_dropped");
        }
    }
}

#[derive(Default)]
pub(crate) struct WireMetadata {
    pub bytes: Option<usize>,
    pub elapsed: Option<Duration>,
    pub code: Option<&'static str>,
}

impl Diagnostics {
    pub(crate) fn capture(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            context: TRACE
                .try_with(Clone::clone)
                .ok()
                .or_else(|| self.context.clone()),
        }
    }
    pub(crate) fn step(
        &self,
        area: &'static str,
        action: &'static str,
        context_id: Option<&str>,
    ) -> StepSpan {
        let span = self.observation(area, action, context_id);
        span.emit("begin", "running");
        span
    }
    pub(crate) fn observation(
        &self,
        area: &'static str,
        action: &'static str,
        context_id: Option<&str>,
    ) -> StepSpan {
        let diagnostics = self.capture();
        let op_id = diagnostics
            .context
            .as_ref()
            .and_then(|c| c.command)
            .unwrap_or_else(|| {
                self.inner
                    .as_ref()
                    .map_or(0, |i| i.sequence.fetch_add(1, Ordering::Relaxed))
            });
        StepSpan {
            diagnostics,
            area,
            action,
            context_id: context_id
                .filter(|id| hex_id(id) || uuid_id(id))
                .map(str::to_owned),
            op_id,
            started: Instant::now(),
            finished: false,
            http_status: None,
            close_code: None,
            os_error: None,
            exit_code: None,
            process_id: None,
            bytes: None,
            elapsed_ms: None,
        }
    }
    pub(crate) fn wire(
        &self,
        connection: &str,
        id: u32,
        action: &'static str,
        phase: &'static str,
        meta: WireMetadata,
    ) {
        if !(hex_id(connection) || uuid_id(connection))
            || !matches!(action, "receive" | "handler" | "serialize" | "send")
            || !matches!(phase, "begin" | "end")
        {
            return;
        }
        let mut record = Record::new("wire", action, phase, meta.code);
        record.connection_id = Some(connection.into());
        record.request_id = Some(id);
        record.bytes = meta.bytes.map(|n| n.min(268_435_456) as u64);
        record.elapsed_ms = meta.elapsed.map(|d| d.as_millis().min(86_400_000) as u64);
        self.send(record);
    }

    pub(crate) fn office_update(&self, space: &str, status: &henia_protocol::SpaceRuntimeUpdate) {
        use henia_protocol::{SpaceRuntimeUpdateCode as Code, SpaceRuntimeUpdateState as State};
        if !hex_id(space) {
            return;
        }
        let action = match status.state {
            State::Idle => "idle",
            State::Checking => "checking",
            State::Current => "current",
            State::Staged => "staged",
            State::Deferred => "deferred",
            State::Updated => "updated",
            State::Unsupported => "unsupported",
            State::Error => "error",
        };
        let code = status.code.map(|code| match code {
            Code::CleanupRequired => "cleanup_required",
            Code::ReleaseUnavailable => "release_unavailable",
            Code::Signature => "signature",
            Code::Network => "network",
            Code::ConfigMissing => "config_missing",
            Code::LegacyRunning => "legacy_running",
            Code::Busy => "busy",
            Code::Ambiguous => "ambiguous",
            Code::Download => "download",
            Code::Compatibility => "compatibility",
            Code::Readiness => "readiness",
            Code::Identity => "identity",
            Code::Cancelled => "cancelled",
            Code::Other => "other",
        });
        let mut record = Record::new("office_update", action, "state", code);
        record.op_id = Some(status.revision.min(9_007_199_254_740_991));
        record.context_id = status
            .operation_id
            .as_deref()
            .filter(|id| hex_id(id))
            .map(str::to_owned);
        if let Some(context) = self.capture().context {
            record.connection_id = context.connection;
            record.request_id = context.request;
        }
        record.ui=serde_json::from_value(serde_json::json!({"area":"office","action":"stage","phase":"state","scope":"office","space_id":space})).ok();
        self.send(record);
    }

    pub(crate) fn wire_received<T: Serialize>(
        &self,
        connection: &str,
        id: u32,
        command: &T,
        bytes: usize,
    ) {
        if !(hex_id(connection) || uuid_id(connection)) {
            return;
        }
        let mut record = Record::new("wire", "receive", "begin", None);
        record.connection_id = Some(connection.into());
        record.request_id = Some(id);
        record.name = Some(type_tag(command));
        record.bytes = Some(bytes.min(268_435_456) as u64);
        self.send(record);
    }
    pub fn is_enabled(&self) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|i| !i.stop.load(Ordering::Acquire) && !i.failed.load(Ordering::Acquire))
    }
    pub fn dropped(&self) -> u64 {
        self.inner
            .as_ref()
            .map_or(0, |i| i.dropped.load(Ordering::Relaxed))
    }
    fn send(&self, record: Record) {
        let Some(inner) = &self.inner else { return };
        inner.active_senders.fetch_add(1, Ordering::SeqCst);
        if inner.stop.load(Ordering::SeqCst)
            || inner.failed.load(Ordering::Acquire)
            || inner.tx.try_send(record).is_err()
        {
            inner.lose(1);
        }
        inner.active_senders.fetch_sub(1, Ordering::SeqCst);
    }
    pub fn record(
        &self,
        area: &'static str,
        action: &'static str,
        phase: &'static str,
        code: Option<&'static str>,
    ) {
        fn token(s: &str) -> bool {
            !s.is_empty()
                && s.len() <= 48
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        }
        if !self.is_enabled() {
            return;
        }
        if !token(area) || !token(action) || !token(phase) || code.is_some_and(|s| !token(s)) {
            if let Some(inner) = &self.inner {
                inner.lose(1);
            }
            return;
        }
        self.send(Record::new(area, action, phase, code));
    }
    pub fn record_ui(&self, entries: Vec<UiEntry>) -> Result<(), &'static str> {
        if entries.len() > 32 {
            return Err("invalid_ui_batch");
        }
        for entry in &entries {
            entry.validate()?;
        }
        for entry in entries {
            let mut record = Record::new("ui", "entry", "state", None);
            record.ui = Some(entry);
            self.send(record);
        }
        Ok(())
    }
    pub(crate) fn command(&self, command: &henia_protocol::Command) -> CommandSpan {
        let name = if self.is_enabled() {
            type_tag(command)
        } else {
            "Other".into()
        };
        let op_id = self
            .inner
            .as_ref()
            .map_or(0, |i| i.sequence.fetch_add(1, Ordering::Relaxed));
        let span = CommandSpan {
            diagnostics: self.capture(),
            name,
            op_id,
            started: Instant::now(),
            finished: false,
        };
        span.emit("begin", None);
        span
    }
    pub(crate) fn event(&self, event: &henia_protocol::Event, session_id: &str) {
        if !self.is_enabled() {
            return;
        }
        let mut record = Record::new("core", "event", "state", None);
        record.name = Some(type_tag(event));
        record.session_id = hex_id(session_id).then(|| session_id.to_owned());
        self.send(record);
    }
}

pub(crate) struct CommandSpan {
    diagnostics: Diagnostics,
    name: String,
    op_id: u64,
    started: Instant,
    finished: bool,
}
impl CommandSpan {
    pub(crate) fn context(&self) -> TraceContext {
        let mut context = self.diagnostics.context.clone().unwrap_or_default();
        context.command = Some(self.op_id);
        context
    }
    fn emit(&self, phase: &'static str, code: Option<&'static str>) {
        let mut record = Record::new("core", "command", phase, code);
        record.name = Some(self.name.clone());
        record.op_id = Some(self.op_id);
        if let Some(context) = &self.diagnostics.context {
            record.connection_id = context.connection.clone();
            record.request_id = context.request;
        }
        if phase == "end" {
            record.elapsed_ms =
                Some(self.started.elapsed().as_millis().min(u64::MAX as u128) as u64);
        }
        self.diagnostics.send(record);
    }
    pub(crate) fn finish(mut self, success: bool) {
        self.finished = true;
        self.emit("end", Some(if success { "ok" } else { "error" }));
    }
}
impl Drop for CommandSpan {
    fn drop(&mut self) {
        if !self.finished {
            self.emit("end", Some("future_dropped"));
        }
    }
}

// The serializer is interrupted at the closing quote of the FIRST type tag.
// No field/value/Debug fallback may visit the command/event payload.
fn type_tag<T: Serialize>(value: &T) -> String {
    struct Prefix {
        bytes: Vec<u8>,
        tag: Option<String>,
    }
    impl Write for Prefix {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            const HEAD: &[u8] = b"{\"type\":\"";
            for &byte in bytes {
                if self.bytes.len() >= 80 {
                    return Err(io::Error::other("tag_limit"));
                }
                let i = self.bytes.len();
                if i < HEAD.len() && byte != HEAD[i] {
                    return Err(io::Error::other("tag_prefix"));
                }
                if i >= HEAD.len() && byte == b'"' {
                    let name = &self.bytes[HEAD.len()..];
                    if !name.is_empty()
                        && name[0].is_ascii_uppercase()
                        && name.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
                    {
                        self.tag = String::from_utf8(name.to_vec()).ok();
                    }
                    return Err(io::Error::other("tag_complete"));
                }
                self.bytes.push(byte);
            }
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut prefix = Prefix {
        bytes: Vec::with_capacity(80),
        tag: None,
    };
    let _ = serde_json::to_writer(&mut prefix, value);
    prefix.tag.unwrap_or_else(|| "Other".into())
}

pub struct DiagnosticsOwner {
    diagnostics: Diagnostics,
    worker: Option<JoinHandle<()>>,
    done: mpsc::Receiver<bool>,
}
impl DiagnosticsOwner {
    pub fn open(data_dir: &Path) -> Self {
        let sink = Rotating::open(data_dir, FILE_BYTES);
        match sink {
            Ok(sink) => Self::spawn(sink),
            Err(_) => Self::disabled(),
        }
    }
    fn disabled() -> Self {
        let (_, done) = mpsc::channel();
        Self {
            diagnostics: Diagnostics::default(),
            worker: None,
            done,
        }
    }
    fn spawn<W: Sink + Send + 'static>(sink: W) -> Self {
        let (tx, rx) = mpsc::sync_channel(QUEUE);
        let (finished, done) = mpsc::channel();
        let inner = Arc::new(Inner {
            tx,
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            dropped: AtomicU64::new(0),
            unreported: AtomicU64::new(0),
            sequence: AtomicU64::new(1),
            active_senders: AtomicU64::new(0),
            started: Instant::now(),
            stop_at_ms: AtomicU64::new(0),
        });
        let diagnostics = Diagnostics {
            inner: Some(inner.clone()),
            context: None,
        };
        let worker = thread::Builder::new()
            .name("henia-diagnostics".into())
            .spawn(move || {
                let complete = work(sink, rx, &inner);
                let _ = finished.send(complete);
            });
        match worker {
            Ok(worker) => Self {
                diagnostics,
                worker: Some(worker),
                done,
            },
            Err(_) => Self::disabled(),
        }
    }
    pub fn handle(&self) -> Diagnostics {
        self.diagnostics.clone()
    }
    pub fn shutdown(mut self, timeout: Duration) -> bool {
        let timeout = timeout.min(Duration::from_secs(2));
        let Some(inner) = &self.diagnostics.inner else {
            return true;
        };
        inner.stop(timeout);
        match self.done.recv_timeout(timeout) {
            Ok(complete) => {
                self.worker
                    .take()
                    .is_some_and(|worker| worker.join().is_ok())
                    && complete
            }
            Err(_) => {
                if self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
                    if let Some(worker) = self.worker.take() {
                        let _ = worker.join();
                    }
                }
                false
            }
        }
    }
}
impl Drop for DiagnosticsOwner {
    fn drop(&mut self) {
        if let Some(inner) = &self.diagnostics.inner {
            if !inner.stop.load(Ordering::Acquire) {
                inner.stop(Duration::from_secs(2));
            }
        }
    }
}

trait Sink {
    fn line(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
    fn discard(&mut self);
}
struct Bounded(Vec<u8>);
impl Write for Bounded {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.0.len() + data.len() >= RECORD {
            return Err(io::Error::other("record_limit"));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn write_record(sink: &mut impl Sink, record: &Record) -> io::Result<()> {
    static ORDINAL: AtomicU64 = AtomicU64::new(1);
    #[derive(Serialize)]
    struct OnDisk<'a> {
        pid: u32,
        core_version: &'static str,
        ordinal: u64,
        #[serde(flatten)]
        record: &'a Record,
    }
    let entry = OnDisk {
        pid: std::process::id(),
        core_version: env!("CARGO_PKG_VERSION"),
        ordinal: ORDINAL.fetch_add(1, Ordering::Relaxed),
        record,
    };
    let mut bytes = Bounded(Vec::with_capacity(RECORD));
    serde_json::to_writer(&mut bytes, &entry).map_err(io::Error::other)?;
    bytes.0.push(b'\n');
    sink.line(&bytes.0)
}
fn work(mut sink: impl Sink, rx: mpsc::Receiver<Record>, inner: &Inner) -> bool {
    let mut last_flush = Instant::now();
    let mut unflushed = 0;
    loop {
        if inner.expired() {
            let remaining = rx.try_iter().count() as u64;
            inner.lose(remaining + unflushed);
            sink.discard();
            return false;
        }
        let lost = inner.unreported.swap(0, Ordering::AcqRel);
        if lost > 0 {
            let mut record = Record::new("diagnostics", "dropped", "state", None);
            record.dropped = Some(lost);
            if write_record(&mut sink, &record).is_err() {
                inner.lose(unflushed + rx.try_iter().count() as u64);
                inner.failed.store(true, Ordering::Release);
                sink.discard();
                return false;
            }
        }
        let received = if inner.stop.load(Ordering::Acquire) {
            rx.try_recv().map_err(|_| mpsc::RecvTimeoutError::Timeout)
        } else {
            rx.recv_timeout(FLUSH)
        };
        match received {
            Ok(record) => {
                if write_record(&mut sink, &record).is_err() {
                    inner.lose(1 + unflushed + rx.try_iter().count() as u64);
                    inner.failed.store(true, Ordering::Release);
                    sink.discard();
                    return false;
                }
                unflushed += 1;
            }
            Err(_) if inner.stop.load(Ordering::Acquire) => {
                // A sender admitted before stop may still be completing try_send.
                if inner.active_senders.load(Ordering::SeqCst) != 0 {
                    thread::yield_now();
                    continue;
                }
                if let Ok(record) = rx.try_recv() {
                    if write_record(&mut sink, &record).is_err() {
                        inner.lose(1 + unflushed + rx.try_iter().count() as u64);
                        inner.failed.store(true, Ordering::Release);
                        sink.discard();
                        return false;
                    }
                    unflushed += 1;
                    continue;
                }
                let complete = sink.flush().is_ok();
                if !complete {
                    inner.lose(unflushed);
                    inner.failed.store(true, Ordering::Release);
                    sink.discard();
                }
                return complete;
            }
            Err(_) => {}
        }
        if last_flush.elapsed() >= FLUSH {
            if sink.flush().is_err() {
                inner.lose(unflushed + rx.try_iter().count() as u64);
                inner.failed.store(true, Ordering::Release);
                sink.discard();
                return false;
            }
            unflushed = 0;
            last_flush = Instant::now();
        }
    }
}

fn no_links(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    let linked = meta.file_type().is_symlink();
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt;
        linked || meta.file_attributes() & 0x400 != 0
    };
    if linked {
        return Err(io::Error::other("diagnostics_link"));
    }
    Ok(meta)
}
fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const NOFOLLOW: i32 = 0o400000;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const NOFOLLOW: i32 = 0x100;
        options.mode(0o600).custom_flags(NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
        // Existing leaves are only rotated, never reopened for writes/append.
        options.create(false).create_new(true).share_mode(1);
    }
    options
}
struct Rotating {
    dir: PathBuf,
    writer: Option<BufWriter<File>>,
    bytes: u64,
    limit: u64,
}
impl Rotating {
    fn open(data_dir: &Path, limit: u64) -> io::Result<Self> {
        // The data folder may lie behind a link the user or the system made (`/var` on macOS);
        // everything else of Henia is there too. Inside it no link is followed.
        fs::create_dir_all(data_dir)?;
        let data_dir = &fs::canonicalize(data_dir)?;
        let dir = data_dir.join("diagnostics");
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let mut builder = builder;
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = no_links(&dir)?;
        if !meta.is_dir() {
            return Err(io::Error::other("diagnostics_directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.uid() != fs::metadata(data_dir)?.uid() || meta.mode() & 0o7777 != 0o700 {
                return Err(io::Error::other("diagnostics_permissions"));
            }
        }
        let mut sink = Self {
            dir,
            writer: None,
            bytes: 0,
            limit,
        };
        for name in FILES {
            sink.validate_leaf(name)?;
        }
        #[cfg(windows)]
        if sink.dir.join(FILES[0]).exists() {
            sink.rotate()?;
        }
        sink.open_active()?;
        Ok(sink)
    }
    fn validate_leaf(&self, name: &str) -> io::Result<()> {
        let path = self.dir.join(name);
        let meta = match no_links(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if !meta.is_file() || meta.len() > self.limit {
            return Err(io::Error::other("diagnostics_file"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1
                || meta.uid() != fs::metadata(&self.dir)?.uid()
                || meta.mode() & 0o7777 != 0o600
            {
                return Err(io::Error::other("diagnostics_permissions"));
            }
        }

        Ok(())
    }
    fn open_active(&mut self) -> io::Result<()> {
        let path = self.dir.join(FILES[0]);
        self.validate_leaf(FILES[0])?;
        let file = options().open(&path)?;
        self.validate_leaf(FILES[0])?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let opened = file.metadata()?;
            let named = no_links(&path)?;
            if opened.dev() != named.dev() || opened.ino() != named.ino() {
                return Err(io::Error::other("diagnostics_changed"));
            }
        }

        self.bytes = file.metadata()?.len();
        self.writer = Some(BufWriter::new(file));
        Ok(())
    }
    fn rotate(&mut self) -> io::Result<()> {
        self.flush()?;
        drop(self.writer.take());
        for parent in self.dir.ancestors() {
            no_links(parent)?;
        }
        for name in FILES {
            self.validate_leaf(name)?;
        }
        let oldest = self.dir.join(FILES[3]);
        if oldest.exists() {
            fs::remove_file(oldest)?;
        }
        for index in (0..3).rev() {
            let old = self.dir.join(FILES[index]);
            if old.exists() {
                fs::rename(old, self.dir.join(FILES[index + 1]))?;
            }
        }
        Ok(())
    }
}
impl Sink for Rotating {
    fn line(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() as u64 > self.limit {
            return Err(io::Error::other("record_limit"));
        }
        if self.bytes + bytes.len() as u64 > self.limit {
            self.rotate()?;
            self.open_active()?;
        }
        self.writer
            .as_mut()
            .ok_or_else(|| io::Error::other("writer_closed"))?
            .write_all(bytes)?;
        self.bytes += bytes.len() as u64;
        Ok(())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.writer.as_mut().map_or(Ok(()), Write::flush)
    }
    fn discard(&mut self) {
        if let Some(writer) = self.writer.take() {
            let _ = writer.into_parts();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    fn records(dir: &Path) -> Vec<serde_json::Value> {
        FILES
            .iter()
            .filter_map(|name| fs::read_to_string(dir.join("diagnostics").join(name)).ok())
            .flat_map(|text| text.lines().map(str::to_owned).collect::<Vec<_>>())
            .map(|line| {
                assert!(line.len() < RECORD);
                serde_json::from_str(&line).unwrap()
            })
            .collect()
    }
    fn ui() -> UiEntry {
        serde_json::from_str(r#"{"area":"transport","action":"request","phase":"begin"}"#).unwrap()
    }

    #[test]
    fn written_entries_identify_process_version_and_writer_order() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        let diagnostics = owner.handle();
        diagnostics.record("native", "start", "begin", None);
        diagnostics.record("startup", "ready", "end", Some("ok"));
        assert!(owner.shutdown(Duration::from_secs(2)));
        let entries = records(dir.path());
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert_eq!(entry["pid"], std::process::id());
            assert_eq!(entry["core_version"], env!("CARGO_PKG_VERSION"));
        }
        assert!(entries[0]["ordinal"].as_u64().unwrap() < entries[1]["ordinal"].as_u64().unwrap());
    }

    #[test]
    fn wire_metadata_is_correlated_validated_and_payload_free() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        let diagnostics = owner.handle();
        let cid = "12345678-1234-4234-8234-123456789012";
        diagnostics.wire(
            cid,
            9,
            "receive",
            "end",
            WireMetadata {
                bytes: Some(17),
                ..Default::default()
            },
        );
        diagnostics.wire(
            cid,
            9,
            "send",
            "end",
            WireMetadata {
                bytes: Some(18),
                code: Some("ok"),
                elapsed: Some(Duration::from_millis(2)),
            },
        );
        diagnostics.wire("private token", 9, "send", "end", Default::default());
        diagnostics.wire(cid, 9, "private payload", "end", Default::default());
        assert!(owner.shutdown(Duration::from_secs(2)));
        let entries = records(dir.path());
        assert_eq!(entries.len(), 2);
        for entry in &entries {
            assert_eq!(entry["request_id"], 9);
            assert_eq!(entry["connection_id"], cid);
            assert!(crate::support_diagnostics::valid_record(entry));
        }
        let text = serde_json::to_string(&entries).unwrap();
        assert!(!text.contains("private"));
    }

    #[test]
    fn updater_journal_keeps_only_typed_state_reason_revision_and_space() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        let status = henia_protocol::SpaceRuntimeUpdate {
            epoch: "private epoch".into(),
            revision: 2,
            state: henia_protocol::SpaceRuntimeUpdateState::Deferred,
            target_version: "private target".into(),
            operation_id: Some("private id".into()),
            installed_version: Some("private version".into()),
            code: Some(henia_protocol::SpaceRuntimeUpdateCode::LegacyRunning),
        };
        owner.handle().office_update(&"a".repeat(32), &status);
        owner.handle().office_update("private path", &status);
        assert!(owner.shutdown(Duration::from_secs(2)));
        let entries = records(dir.path());
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["area"], "office_update");
        assert_eq!(entries[0]["action"], "deferred");
        assert_eq!(entries[0]["code"], "legacy_running");
        assert_eq!(entries[0]["op_id"], 2);
        assert!(crate::support_diagnostics::valid_record(&entries[0]));
        assert!(!serde_json::to_string(&entries).unwrap().contains("private"));
    }

    struct NeverSerialize<'a>(&'a AtomicUsize);
    impl Serialize for NeverSerialize<'_> {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(serde::ser::Error::custom("payload_visited"))
        }
    }
    #[derive(Serialize)]
    struct Tagged<T> {
        #[serde(rename = "type")]
        kind: &'static str,
        attachment: T,
    }

    #[test]
    fn first_type_tag_never_visits_payload_and_unknown_never_falls_back() {
        let visits = AtomicUsize::new(0);
        assert_eq!(
            type_tag(&Tagged {
                kind: "SendMessage",
                attachment: NeverSerialize(&visits)
            }),
            "SendMessage"
        );
        assert_eq!(visits.load(Ordering::SeqCst), 0);
        #[derive(Serialize)]
        struct Unknown<T> {
            private_payload: T,
        }
        assert_eq!(
            type_tag(&Unknown {
                private_payload: NeverSerialize(&visits)
            }),
            "Other"
        );
        assert_eq!(visits.load(Ordering::SeqCst), 0);
        assert_eq!(
            type_tag(&Tagged {
                kind: "https://private.invalid/key",
                attachment: NeverSerialize(&visits)
            }),
            "Other"
        );
        assert_eq!(visits.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn huge_real_attachment_uses_only_bounded_type_prefix() {
        let command = henia_protocol::Command::SaveAttachment {
            session_id: "private_session".into(),
            name: "https://private.invalid/file?key=secret".into(),
            data: "SENSITIVE".repeat(1024 * 1024),
        };
        assert_eq!(type_tag(&command), "SaveAttachment");
    }

    #[test]
    fn ui_schema_rejects_unknown_fields_enums_ids_and_ranges() {
        assert_eq!(ui().scope, UiScope::Desktop);
        let invalid = [
            r#"{"area":"ui","action":"click","phase":"state","message":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","url":"https://private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","argv":[]}"#,
            r#"{"area":"ui","action":"click","phase":"state","label":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","key":"private"}"#,
            r#"{"area":"invalid","action":"click","phase":"state"}"#,
            r#"{"area":"ui","action":"message","phase":"state"}"#,
            r#"{"area":"ui","action":"click","phase":"other"}"#,
            r#"{"area":"ui","action":"click","phase":"state","scope":"remote"}"#,
            r#"{"area":"ui","action":"click","phase":"state","operation":"GetSession"}"#,
            r#"{"area":"ui","action":"click","phase":"state","channel":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","space_id":"../private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","connection_id":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","elapsed_ms":86400001}"#,
            r#"{"area":"ui","action":"click","phase":"state","bytes":50331649}"#,
            r#"{"area":"ui","action":"click","phase":"state","close_code":999}"#,
            r#"{"area":"ui","action":"click","phase":"state","close_code":5000}"#,
            r#"{"area":"ui","action":"click","phase":"state","request_id":4294967296}"#,
            r#"{"area":"ui","action":"click","phase":"state","dropped":-1}"#,
            r#"{"area":"ui","action":"click","phase":"state","stage":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","code":"private"}"#,
            r#"{"area":"ui","action":"click","phase":"state","target":"private"}"#,
        ];
        for raw in invalid {
            assert!(serde_json::from_str::<UiEntry>(raw).is_err());
        }
        let mut valid = ui();
        valid.channel = Some("01234567-89ab-cdef-0123-456789abcdef".into());
        valid.connection_id = valid.channel.clone();
        valid.space_id = Some("a".repeat(32));
        valid.elapsed_ms = Some(86_400_000);
        valid.bytes = Some(50_331_648);
        valid.close_code = Some(4999);
        assert!(serde_json::from_value::<UiEntry>(serde_json::to_value(valid).unwrap()).is_ok());
    }

    /// The page and the core keep the same list: an entry the core does not know would take
    /// its whole batch with it.
    #[test]
    fn everything_the_schema_allows_from_the_page_is_accepted() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../../../diagnostics/schema.json")).unwrap();
        let base = serde_json::json!({ "area": "ui", "action": "click", "phase": "state" });
        let accepted = |key: &str, value: &serde_json::Value| {
            let mut entry = base.clone();
            entry[key] = value.clone();
            serde_json::from_value::<UiEntry>(entry).is_ok()
        };
        for (key, values) in schema["ui"]["enums"].as_object().unwrap() {
            for value in values.as_array().unwrap() {
                assert!(accepted(key, value), "{key}: {value}");
            }
        }
        for (key, range) in schema["ui"]["numbers"].as_object().unwrap() {
            for value in range.as_array().unwrap() {
                assert!(accepted(key, value), "{key}: {value}");
            }
        }
    }

    #[test]
    fn entire_ui_batch_validates_before_any_record_is_sent() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        let handle = owner.handle();
        let mut invalid = ui();
        invalid.space_id = Some("private".into());
        assert_eq!(
            handle.record_ui(vec![ui(), invalid]),
            Err("invalid_ui_entry")
        );
        assert_eq!(handle.record_ui(vec![ui(); 33]), Err("invalid_ui_batch"));
        assert!(owner.shutdown(Duration::from_secs(2)));
        assert!(records(dir.path()).is_empty());
    }

    #[test]
    fn command_event_and_ui_records_exclude_private_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        let handle = owner.handle();
        let secret = "SECRET_KEY_MSG_ARGV_URL_https://private.invalid/?token=topsecret";
        let command = henia_protocol::Command::SaveAttachment {
            session_id: secret.into(),
            name: secret.into(),
            data: secret.into(),
        };
        handle.command(&command).finish(false);
        drop(handle.command(&command));
        handle.event(
            &henia_protocol::Event::SpaceCoreMessage {
                space_id: secret.into(),
                connection_id: secret.into(),
                data: secret.into(),
            },
            &"a".repeat(32),
        );
        handle.record_ui(vec![ui()]).unwrap();
        handle.record("native", "connect", "end", Some("ok"));
        handle.record(
            "native",
            "https://private.invalid/?token=topsecret",
            "state",
            None,
        );
        assert!(owner.shutdown(Duration::from_secs(2)));
        let values = records(dir.path());
        let text = serde_json::to_string(&values).unwrap();
        assert!(!text.contains(secret));
        assert!(!text.contains("topsecret"));
        assert!(!text.contains("https://"));
        assert!(values
            .iter()
            .any(|r| r["name"] == "SaveAttachment" && r["code"] == "error"));
        assert!(values.iter().any(|r| r["code"] == "future_dropped"));
        assert!(!text.contains("backend_cancel"));
        assert!(values.iter().any(|r| r["name"] == "SpaceCoreMessage"));
        assert!(!handle.is_enabled());
    }

    #[test]
    fn rotation_keeps_exactly_four_bounded_files() {
        let dir = tempfile::tempdir().unwrap();
        let mut sink = Rotating::open(dir.path(), 256).unwrap();
        for _ in 0..100 {
            sink.line(&[b'x'; 100]).unwrap();
        }
        sink.flush().unwrap();
        drop(sink);
        let files: Vec<_> = fs::read_dir(dir.path().join("diagnostics"))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(files.len(), 4);
        for file in files {
            assert!(file.metadata().unwrap().len() <= 256);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_existing_hardlink_is_never_opened_for_append() {
        let dir = tempfile::tempdir().unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        assert!(owner.shutdown(Duration::from_secs(2)));
        let active = dir.path().join("diagnostics/harness.jsonl");
        fs::write(&active, b"outside_alias_must_not_change").unwrap();
        let alias = dir.path().join("alias");
        fs::hard_link(&active, &alias).unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        assert!(owner.handle().is_enabled());
        owner
            .handle()
            .record("core", "request", "state", Some("ok"));
        assert!(owner.shutdown(Duration::from_secs(2)));
        assert_eq!(fs::read(&alias).unwrap(), b"outside_alias_must_not_change");
        let text = fs::read_to_string(active).unwrap();
        assert!(!text.contains("outside_alias"));
        assert!(text.contains("request"));
    }

    struct Slow {
        entered: Option<mpsc::Sender<()>>,
        release: mpsc::Receiver<()>,
        lines: Arc<Mutex<Vec<Vec<u8>>>>,
    }
    impl Sink for Slow {
        fn line(&mut self, data: &[u8]) -> io::Result<()> {
            if let Some(entered) = self.entered.take() {
                let _ = entered.send(());
                self.release
                    .recv_timeout(Duration::from_secs(2))
                    .map_err(io::Error::other)?;
            }
            self.lines.lock().unwrap().push(data.to_vec());
            Ok(())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn discard(&mut self) {}
    }
    #[test]
    fn gated_slow_writer_has_no_producer_hol_and_reports_backpressure() {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let owner = DiagnosticsOwner::spawn(Slow {
            entered: Some(entered),
            release: wait,
            lines: lines.clone(),
        });
        let handle = owner.handle();
        handle.record("core", "request", "begin", None);
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let began = Instant::now();
        handle
            .command(&henia_protocol::Command::SaveAttachment {
                session_id: "private".into(),
                name: "private".into(),
                data: "private".repeat(1024),
            })
            .finish(true);
        for _ in 0..QUEUE * 2 {
            handle.record("core", "request", "state", None);
        }
        assert!(began.elapsed() < Duration::from_millis(500));
        assert!(handle.dropped() > 0);
        release.send(()).unwrap();
        assert!(owner.shutdown(Duration::from_secs(2)));
        let lines = lines.lock().unwrap();
        assert!(lines
            .iter()
            .any(
                |line| serde_json::from_slice::<serde_json::Value>(line).unwrap()["dropped"]
                    .as_u64()
                    .is_some_and(|n| n > 0)
            ));
        // Live handles do not keep the worker alive or change who owns shutdown.
        assert!(!handle.is_enabled());
    }

    #[test]
    fn owner_drop_is_nonblocking_and_stops_with_live_handles() {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let owner = DiagnosticsOwner::spawn(Slow {
            entered: Some(entered),
            release: wait,
            lines,
        });
        let handle = owner.handle();
        let inner = handle.inner.clone().unwrap();
        handle.record("core", "request", "begin", None);
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        // Keep the join handle in the test, so the detached Drop path is still reaped.
        let mut owner = owner;
        let worker = owner.worker.take().unwrap();
        let began = Instant::now();
        drop(owner);
        assert!(began.elapsed() < Duration::from_millis(100));
        assert!(inner.stop.load(Ordering::Acquire));
        release.send(()).unwrap();
        worker.join().unwrap();
        assert!(!handle.is_enabled());
    }

    #[test]
    fn shutdown_timeout_reports_incomplete_and_does_not_wait_for_slow_io() {
        let (entered, ready) = mpsc::channel();
        let (release, wait) = mpsc::channel();
        let lines = Arc::new(Mutex::new(Vec::new()));
        let mut owner = DiagnosticsOwner::spawn(Slow {
            entered: Some(entered),
            release: wait,
            lines,
        });
        let handle = owner.handle();
        handle.record("core", "request", "begin", None);
        ready.recv_timeout(Duration::from_secs(1)).unwrap();
        let worker = owner.worker.take().unwrap();
        let began = Instant::now();
        let complete = owner.shutdown(Duration::from_millis(20));
        let elapsed = began.elapsed();
        release.send(()).unwrap();
        worker.join().unwrap();
        assert!(!complete);
        assert!(elapsed < Duration::from_millis(500));
        assert!(handle.dropped() > 0);
        assert!(!handle.is_enabled());
    }

    #[test]
    fn io_failures_disable_nonfatally_and_worker_failure_is_visible() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("diagnostics"), b"not a directory").unwrap();
        let owner = DiagnosticsOwner::open(dir.path());
        assert!(!owner.handle().is_enabled());
        owner.handle().record("core", "request", "begin", None);
        assert!(owner.shutdown(Duration::from_secs(2)));
        struct Broken;
        impl Sink for Broken {
            fn line(&mut self, _: &[u8]) -> io::Result<()> {
                Err(io::Error::other("fixture_failure"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("fixture_failure"))
            }
            fn discard(&mut self) {}
        }
        let owner = DiagnosticsOwner::spawn(Broken);
        let handle = owner.handle();
        handle.record("core", "request", "begin", None);
        assert!(!owner.shutdown(Duration::from_secs(2)));
        assert!(!handle.is_enabled());
        assert!(handle.dropped() > 0);
    }

    #[cfg(unix)]
    #[test]
    fn unix_links_and_insecure_modes_are_rejected_without_chmod() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        symlink(outside.path(), dir.path().join("diagnostics")).unwrap();
        assert!(!DiagnosticsOwner::open(dir.path()).handle().is_enabled());
        // The way to the data folder may be a link, the journal in it may not.
        let link = outside.path().join("data");
        let real = tempfile::tempdir().unwrap();
        symlink(real.path(), &link).unwrap();
        assert!(DiagnosticsOwner::open(&link).handle().is_enabled());
        assert!(real.path().join("diagnostics/harness.jsonl").exists());
        fs::remove_file(dir.path().join("diagnostics")).unwrap();
        fs::create_dir(dir.path().join("diagnostics")).unwrap();
        fs::set_permissions(
            dir.path().join("diagnostics"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let path = dir.path().join("diagnostics/harness.jsonl");
        fs::write(&path, b"").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!DiagnosticsOwner::open(dir.path()).handle().is_enabled());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&path, outside.path().join("alias")).unwrap();
        assert!(!DiagnosticsOwner::open(dir.path()).handle().is_enabled());
    }
}
