//! Usage data, only with the user's consent. What may be sent is `telemetry/schema.json`,
//! and nothing else: an event is a Rust value whose fields are enums, counts and checked
//! short codes, so no text of the user can get into one by mistake.
//!
//! Until the user says yes nothing is collected and no id exists. With a yes a random
//! install id is made and events wait in `telemetry.json` in the data folder, next to a log
//! of the batches sent, until a batch goes out every fifteen minutes and on close. The file
//! is rewritten whole, so a no or a reset leaves neither the old id nor the old events.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use henia_protocol::{
    PermissionMode, TelemetryBatch, TelemetryConsent, TelemetryContext, TelemetryPast,
    TelemetrySent, TelemetryStatus, TelemetryValue,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::store::Store;
use crate::{lock, now_ms};

/// The list of what may be sent, built in so the UI shows exactly what this core sends.
pub const SCHEMA: &str = include_str!("../../../telemetry/schema.json");

/// The server, the same one updates come from, and the only one. A build for a local
/// test server sets `HENIA_TELEMETRY_BASE` at compile time.
pub const BASE_URL: &str = match option_env!("HENIA_TELEMETRY_BASE") {
    Some(url) => url,
    None => "https://updates.henia.tech",
};
/// The same server under Henia's other domain, used when the first cannot be reached.
pub const FALLBACK_URL: &str = "https://updates.henia.site";

/// The same address under the other domain, `None` for any other server.
pub fn other_domain(url: &str) -> Option<String> {
    const MAIN: &str = "https://updates.henia.tech";
    url.strip_prefix(MAIN)
        .map(|rest| format!("{FALLBACK_URL}{rest}"))
        .or_else(|| {
            url.strip_prefix(FALLBACK_URL)
                .map(|rest| format!("{MAIN}{rest}"))
        })
}
const ENDPOINT: &str = "/v1/telemetry";

const CONSENT: &str = "telemetry_consent";
const CONTEXT: &str = "telemetry_context";
const DECIDED_AT: &str = "telemetry_decided_at";
/// Whether the summary of past usage is wanted or was sent.
pub const PAST: &str = "telemetry_past";
const FILE: &str = "telemetry.json";
/// Events waiting longer than this, or beyond this many, are thrown away, oldest first.
pub const MAX_QUEUE: usize = 1000;
pub const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
/// Batches kept in the local log of what was sent.
const MAX_LOG: usize = 20;
/// The schema's limits on one batch.
const MAX_EVENTS: usize = 200;
const MAX_BYTES: usize = 65536;
const MAX_INT: u64 = 1_000_000_000;
pub const SEND_EVERY: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    Native,
    Acp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Agent {
    ClaudeCode,
    Codex,
    Gemini,
    Opencode,
    QwenCode,
    Copilot,
    Cursor,
    Goose,
    Other,
    None,
}

impl Agent {
    /// A known agent by its id in Henia; the user's own agents are always `other`.
    pub fn of(agent_id: &str, custom: bool) -> Self {
        if custom {
            return Self::Other;
        }
        match agent_id {
            "claude-acp" | "claude-code" => Self::ClaudeCode,
            "codex-acp" | "codex" => Self::Codex,
            "gemini" => Self::Gemini,
            "opencode" => Self::Opencode,
            "qwen-code" => Self::QwenCode,
            "github-copilot-cli" | "copilot" => Self::Copilot,
            "cursor" => Self::Cursor,
            "goose" => Self::Goose,
            _ => Self::Other,
        }
    }
}

/// The kind of provider. A provider at an address of the user's choice is `custom`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Venice,
    Openrouter,
    Openai,
    Anthropic,
    Custom,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Read,
    Write,
    Edit,
    Shell,
    Search,
    Plan,
    Mcp,
    Browser,
    Image,
    Computer,
    Delegate,
    Skill,
    Memory,
    Schedule,
    Other,
}

impl Tool {
    /// The kind of one of Henia's own tools by its name. `memory` says an MCP tool belongs
    /// to the long-term memory server.
    pub fn of(name: &str, memory: bool) -> Self {
        match name {
            "read_file" | "list_dir" => Self::Read,
            "write_file" => Self::Write,
            "edit_file" => Self::Edit,
            "shell" => Self::Shell,
            "glob" | "grep" => Self::Search,
            "update_plan" => Self::Plan,
            "generate_image" => Self::Image,
            "computer" => Self::Computer,
            "delegate" => Self::Delegate,
            "load_skill" => Self::Skill,
            "schedule" => Self::Schedule,
            _ if name.starts_with("browser_") => Self::Browser,
            _ if name.starts_with("mcp__") && memory => Self::Memory,
            _ if name.starts_with("mcp__") => Self::Mcp,
            _ => Self::Other,
        }
    }

    /// The kind of an external agent's tool call, as ACP names it.
    pub fn of_acp(kind: Option<henia_protocol::ToolCallKind>) -> Self {
        use henia_protocol::ToolCallKind as K;
        match kind {
            Some(K::Read) => Self::Read,
            Some(K::Edit | K::Move) => Self::Edit,
            Some(K::Delete) => Self::Write,
            Some(K::Search) => Self::Search,
            Some(K::Execute) => Self::Shell,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Provider,
    Agent,
    Mcp,
    Update,
    Browser,
    Import,
    Memory,
    Core,
    Ui,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Session,
    Subsession,
    Subagent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    Stopped,
    Error,
    Limit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Once,
    Always,
    Deny,
    Edited,
    AutoAllowed,
    AutoAsked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    SendNow,
    Queue,
    Subagent,
    Subsession,
    PromoteSubagent,
    Schedule,
    LimitWait,
    LimitResumeNow,
    SwitchModel,
    Browser,
    BrowserTakeOver,
    ImageGeneration,
    ComputerUse,
    RemoteAccess,
    PairDevice,
    McpAdd,
    McpSignIn,
    SkillToggle,
    Import,
    MemoryConnect,
    MemoryDisconnect,
    PromptEdit,
    RawRequestView,
    RulesEdit,
    ThemeSwitch,
    TrayOpen,
    SetupAgain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Welcome,
    Privacy,
    How,
    Agents,
    Provider,
    Defaults,
    Memory,
    Import,
    Project,
    Ready,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepAction {
    Shown,
    Next,
    Back,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateStep {
    Found,
    Downloaded,
    Installed,
    Failed,
    Declined,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Dark,
    Light,
    System,
}

/// Text that passes only when every character is one of `allowed` and it is short enough.
fn checked(text: &str, max: usize, allowed: impl Fn(char) -> bool) -> Option<String> {
    (!text.is_empty() && text.chars().count() <= max && text.chars().all(allowed))
        .then(|| text.to_string())
}

/// A model id from a provider's public catalog, or `custom`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Model(String);

impl Model {
    pub fn custom() -> Self {
        Self("custom".into())
    }

    /// The model as the catalog names it, only for a known provider and a model listed in
    /// its catalog; anything else is `custom`.
    pub fn of(provider: Provider, id: &str, in_catalog: bool) -> Self {
        let known = !matches!(provider, Provider::Custom | Provider::None);
        // A fine-tuned model is named after the account that made it.
        let public = !id.starts_with("ft:") && !id.contains(":ft-");
        match (
            known && in_catalog && public,
            Self::try_from(id.to_string()),
        ) {
            (true, Ok(model)) => model,
            _ => Self::custom(),
        }
    }
}

impl TryFrom<String> for Model {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        checked(&text, 80, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || "._-/:".contains(c)
        })
        .map(Self)
        .ok_or_else(|| "not a model id".into())
    }
}

/// A short error code such as `http_429`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Code(String);

impl Code {
    /// Codes are written in the source, never taken from a message.
    pub fn of(code: &'static str) -> Self {
        Self::try_from(code.to_string()).unwrap_or_else(|_| Self("other".into()))
    }

    pub fn http(status: u16) -> Self {
        Self(format!("http_{status}"))
    }
}

impl TryFrom<String> for Code {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        checked(&text, 40, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
        })
        .map(Self)
        .ok_or_else(|| "not a code".into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Version(String);

impl TryFrom<String> for Version {
    type Error = String;
    fn try_from(text: String) -> Result<Self, String> {
        let starts = text.chars().next().is_some_and(|c| c.is_ascii_digit());
        checked(&text, 32, |c| {
            c.is_ascii_alphanumeric() || ".-+".contains(c)
        })
        .filter(|_| starts)
        .map(Self)
        .ok_or_else(|| "not a version".into())
    }
}

/// One event of the schema. Counts are capped at the schema's maximum when sent.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", content = "props", rename_all = "snake_case")]
pub enum Event {
    AppStart {
        cold_start_ms: u64,
    },
    AppSession {
        minutes: u64,
        sessions_open: u64,
    },
    OnboardingStep {
        step: Step,
        action: StepAction,
    },
    OnboardingDone {
        seconds: u64,
        path_cli: bool,
        path_api: bool,
        imported_mcp: u64,
        imported_skills: u64,
        memory: bool,
    },
    SessionNew {
        engine: Engine,
        agent: Agent,
        provider: Provider,
        kind: Kind,
    },
    TurnDone {
        engine: Engine,
        provider: Provider,
        model: Model,
        seconds: u64,
        tool_calls: u64,
        tokens_in: u64,
        tokens_out: u64,
        outcome: Outcome,
        queued: u64,
        send_now: u64,
    },
    ToolUse {
        tool: Tool,
        count: u64,
        failed: u64,
    },
    Permission {
        mode: PermissionMode,
        tool: Tool,
        decision: Decision,
    },
    Feature {
        name: Feature,
    },
    Error {
        area: Area,
        code: Code,
    },
    Update {
        step: UpdateStep,
        from: Version,
        to: Version,
    },
    SettingsDaily {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        theme: Option<Theme>,
        default_mode: PermissionMode,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        close_to_tray: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        auto_update: Option<bool>,
        providers: u64,
        agents: u64,
        mcp_servers: u64,
        skills: u64,
        memory: bool,
        remote_access: bool,
    },
}

impl Event {
    /// The event as it goes over the wire: `{ name, at, props }`.
    pub fn wire(&self, at: u64) -> Value {
        let mut value = serde_json::to_value(self).unwrap_or(Value::Null);
        if let Some(props) = value.get_mut("props").and_then(Value::as_object_mut) {
            for prop in props.values_mut() {
                if let Some(n) = prop.as_u64() {
                    *prop = json!(n.min(MAX_INT));
                }
            }
        }
        value["at"] = json!(at);
        value
    }

    /// An event the UI reports. Only events the UI alone sees are taken, with values the
    /// schema lists; anything else gives `None`.
    pub fn from_ui(name: &str, props: &[(String, TelemetryValue)]) -> Option<Self> {
        let map: Map<String, Value> = props
            .iter()
            .map(|(key, value)| {
                let value = match value {
                    TelemetryValue::Bool(b) => json!(b),
                    TelemetryValue::Int(n) => json!(n),
                    TelemetryValue::Text(t) => json!(t),
                };
                (key.clone(), value)
            })
            .collect();
        let event: Self = serde_json::from_value(json!({ "name": name, "props": map })).ok()?;
        let from_ui = match &event {
            Self::AppStart { .. }
            | Self::OnboardingStep { .. }
            | Self::OnboardingDone { .. }
            | Self::Update { .. } => true,
            Self::Feature { name } => matches!(
                name,
                Feature::ThemeSwitch | Feature::TrayOpen | Feature::SetupAgain
            ),
            Self::Error { area, .. } => matches!(area, Area::Ui | Area::Update),
            _ => false,
        };
        from_ui.then_some(event)
    }
}

/// What `telemetry.json` holds while consent is on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Saved {
    install_id: String,
    /// `(seq, event)` in order.
    queue: Vec<(u64, Value)>,
    next_seq: u64,
    /// Newest first.
    sent: Vec<TelemetryBatch>,
    last_sent_at: Option<u64>,
    /// The local day the last daily summary was made for.
    daily: Option<String>,
}

pub struct Telemetry {
    on: AtomicBool,
    file: PathBuf,
    portable: bool,
    state: Mutex<Option<Saved>>,
    context: Mutex<TelemetryContext>,
    base: Mutex<String>,
    pub(crate) sending: tokio::sync::Mutex<()>,
    /// Woken by a no or a reset, so that a batch on its way is dropped.
    stopped: tokio::sync::Notify,
    pub(crate) client: reqwest::Client,
    /// When this core started, for `app_session`.
    pub started_at: u64,
}

fn new_install_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

impl Telemetry {
    pub fn open(store: &Store, data_dir: &std::path::Path, portable: bool) -> Self {
        let file = data_dir.join(FILE);
        let on = consent(store) == TelemetryConsent::On;
        let state = if on {
            let saved: Option<Saved> = fs::read_to_string(&file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok());
            Some(saved.unwrap_or_else(|| Saved {
                install_id: new_install_id(),
                ..Default::default()
            }))
        } else {
            // Nothing is kept without a yes, whatever an older run left.
            let _ = fs::remove_file(&file);
            None
        };
        let telemetry = Self {
            on: AtomicBool::new(on),
            file,
            portable,
            state: Mutex::new(state),
            context: Mutex::new(
                store
                    .json_setting(CONTEXT)
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
            ),
            base: Mutex::new(BASE_URL.to_string()),
            sending: tokio::sync::Mutex::new(()),
            stopped: tokio::sync::Notify::new(),
            client: reqwest::Client::new(),
            started_at: now_ms(),
        };
        if on {
            telemetry.save(&lock(&telemetry.state));
        }
        telemetry
    }

    /// Where batches go. Tests and `henia-core serve` point this at a local server.
    #[doc(hidden)]
    pub fn set_base(&self, base: &str) {
        *lock(&self.base) = base.to_string();
    }

    pub fn is_on(&self) -> bool {
        self.on.load(Ordering::SeqCst)
    }

    /// Keeps the event for the next batch. Does nothing at all without consent.
    pub fn record(&self, event: Event) {
        if !self.is_on() {
            return;
        }
        let mut state = lock(&self.state);
        let Some(saved) = state.as_mut() else { return };
        let now = now_ms();
        let seq = saved.next_seq;
        saved.next_seq += 1;
        saved.queue.push((seq, event.wire(now)));
        trim(saved, now);
        self.save(&state);
    }

    /// Writes the file whole: a new file replaces the old in one step.
    fn save(&self, state: &Option<Saved>) {
        let Some(saved) = state else {
            let _ = fs::remove_file(&self.file);
            return;
        };
        let Ok(text) = serde_json::to_string(saved) else {
            return;
        };
        let temp = self.file.with_extension("json.tmp");
        if fs::write(&temp, text).is_ok() {
            let _ = fs::rename(&temp, &self.file);
        }
    }

    pub fn set_consent(&self, store: &Store, consent: TelemetryConsent) -> Result<(), String> {
        store.set_json_setting(CONSENT, &consent)?;
        let decided_at = (consent != TelemetryConsent::Unset).then(|| now_ms().to_string());
        store.set_setting(DECIDED_AT, decided_at.as_deref())?;
        let mut state = lock(&self.state);
        match consent {
            TelemetryConsent::On => {
                if state.is_none() {
                    *state = Some(Saved {
                        install_id: new_install_id(),
                        ..Default::default()
                    });
                }
                self.on.store(true, Ordering::SeqCst);
            }
            _ => {
                store.set_setting(PAST, None)?;
                self.on.store(false, Ordering::SeqCst);
                *state = None;
                // A batch on its way is called back.
                self.stopped.notify_waiters();
            }
        }
        self.save(&state);
        Ok(())
    }

    /// The id batches are made with now, `None` without consent.
    pub(crate) fn current_id(&self) -> Option<String> {
        lock(&self.state).as_ref().map(|s| s.install_id.clone())
    }

    /// A new id; the old one goes with the queue and the log.
    pub fn reset_id(&self) -> Result<(), String> {
        let mut state = lock(&self.state);
        let Some(saved) = state.as_mut() else {
            return Err("Usage data is off: there is no id to reset.".into());
        };
        *saved = Saved {
            install_id: new_install_id(),
            daily: saved.daily.clone(),
            ..Default::default()
        };
        self.save(&state);
        self.stopped.notify_waiters();
        Ok(())
    }

    pub fn status(&self, store: &Store) -> TelemetryStatus {
        let state = lock(&self.state);
        TelemetryStatus {
            consent: consent(store),
            decided_at: store
                .setting(DECIDED_AT)
                .ok()
                .flatten()
                .and_then(|at| at.parse().ok()),
            install_id: state.as_ref().map(|s| s.install_id.clone()),
            pending: state.as_ref().map_or(0, |s| s.queue.len() as u32),
            last_sent_at: state.as_ref().and_then(|s| s.last_sent_at),
            past: past(store),
        }
    }

    /// The full address of an endpoint of the server.
    /// After a server that did not answer: the next request goes to the other domain.
    pub(crate) fn fall_back(&self) {
        let mut base = lock(&self.base);
        if let Some(other) = other_domain(&base) {
            *base = other;
        }
    }

    pub(crate) fn url(&self, path: &str) -> String {
        format!("{}{path}", lock(&self.base).trim_end_matches('/'))
    }

    /// Whether the server took a batch from the current install id.
    pub(crate) fn known(&self) -> bool {
        lock(&self.state)
            .as_ref()
            .is_some_and(|s| s.last_sent_at.is_some())
    }

    /// Adds a request to the log of what was sent, if the id it was made with still holds.
    pub(crate) fn log(&self, install_id: &str, batch: TelemetryBatch) {
        let mut state = lock(&self.state);
        let Some(saved) = state.as_mut().filter(|s| s.install_id == install_id) else {
            return;
        };
        saved.sent.insert(0, batch);
        saved.sent.truncate(MAX_LOG);
        self.save(&state);
    }

    pub fn sent(&self) -> TelemetrySent {
        let state = lock(&self.state);
        TelemetrySent {
            pending: state
                .iter()
                .flat_map(|s| s.queue.iter().map(|(_, e)| e.to_string()))
                .collect(),
            batches: state.as_ref().map(|s| s.sent.clone()).unwrap_or_default(),
        }
    }

    pub fn set_context(&self, store: &Store, context: TelemetryContext) -> Result<(), String> {
        store.set_json_setting(CONTEXT, &context)?;
        *lock(&self.context) = context;
        Ok(())
    }

    pub fn context(&self) -> TelemetryContext {
        lock(&self.context).clone()
    }

    /// Whether today's summary is still to be made; marks it made.
    pub fn daily_due(&self, today: &str) -> bool {
        let mut state = lock(&self.state);
        let Some(saved) = state.as_mut() else {
            return false;
        };
        if saved.daily.as_deref() == Some(today) {
            return false;
        }
        saved.daily = Some(today.to_string());
        self.save(&state);
        true
    }

    pub(crate) fn app(&self) -> Value {
        let context = self.context();
        let mut app = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "portable": self.portable,
        });
        let os = match std::env::consts::OS {
            "windows" | "linux" | "macos" => Some(std::env::consts::OS),
            _ => None,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" | "aarch64" => Some(std::env::consts::ARCH),
            _ => None,
        };
        let channel = context
            .channel
            .filter(|c| matches!(c.as_str(), "stable" | "beta"));
        let locale = context
            .locale
            .and_then(|l| checked(&l, 12, |c| c.is_ascii_alphanumeric() || c == '-'));
        for (key, value) in [
            ("os", os.map(str::to_string)),
            ("arch", arch.map(str::to_string)),
            ("channel", channel),
            ("locale", locale),
        ] {
            if let Some(value) = value {
                app[key] = json!(value);
            }
        }
        app
    }

    /// Sends what waits, in batches within the schema's limits. Quiet on every failure:
    /// what is not taken waits for the next time.
    pub async fn flush(&self) {
        let _sending = self.sending.lock().await;
        loop {
            let Some((install_id, seqs, body)) = self.next_batch() else {
                return;
            };
            // A no or a new id since the batch was made: it does not go out, and a request
            // already on its way is dropped.
            let stopped = self.stopped.notified();
            tokio::pin!(stopped);
            stopped.as_mut().enable();
            if !self.is_on() || self.current_id().as_ref() != Some(&install_id) {
                return;
            }
            let url = self.url(ENDPOINT);
            let request = self
                .client
                .post(&url)
                .header("content-type", "application/json")
                .body(body.clone())
                .timeout(Duration::from_secs(20))
                .send();
            let sent = tokio::select! {
                sent = request => sent,
                _ = stopped => return,
            };
            let Ok(response) = sent else {
                self.fall_back();
                return;
            };
            let status = response.status().as_u16();
            // Taken, or refused for good (a bad batch would be refused again): either way
            // these events are done. Busy or failing: they wait.
            let done =
                (200..300).contains(&status) || ((400..500).contains(&status) && status != 429);
            {
                let mut state = lock(&self.state);
                let Some(saved) = state.as_mut().filter(|s| s.install_id == install_id) else {
                    return;
                };
                saved.sent.insert(
                    0,
                    TelemetryBatch {
                        at: now_ms(),
                        url,
                        body,
                        status: Some(status),
                    },
                );
                saved.sent.truncate(MAX_LOG);
                if done {
                    saved.queue.retain(|(seq, _)| !seqs.contains(seq));
                    if (200..300).contains(&status) {
                        saved.last_sent_at = Some(now_ms());
                    }
                }
                self.save(&state);
            }
            if !done {
                return;
            }
        }
    }

    /// The next batch: its id, the events it carries and its body.
    fn next_batch(&self) -> Option<(String, HashSet<u64>, String)> {
        let mut state = lock(&self.state);
        let saved = state.as_mut()?;
        trim(saved, now_ms());
        if saved.queue.is_empty() {
            return None;
        }
        let mut envelope = json!({
            "schema": 1,
            "install_id": saved.install_id,
            "sent_at": now_ms(),
            "app": self.app(),
            "events": [],
        });
        let base = serde_json::to_string(&envelope).ok()?.len();
        let mut size = base;
        let mut events = Vec::new();
        let mut seqs = HashSet::new();
        for (seq, event) in &saved.queue {
            let len = event.to_string().len() + 1;
            if events.len() == MAX_EVENTS || size + len > MAX_BYTES {
                break;
            }
            size += len;
            events.push(event.clone());
            seqs.insert(*seq);
        }
        envelope["events"] = Value::Array(events);
        Some((
            saved.install_id.clone(),
            seqs,
            serde_json::to_string(&envelope).ok()?,
        ))
    }
}

/// Drops events past the age or count limit, oldest first.
fn trim(saved: &mut Saved, now: u64) {
    saved
        .queue
        .retain(|(_, e)| e["at"].as_u64().is_some_and(|at| at + MAX_AGE_MS >= now));
    let extra = saved.queue.len().saturating_sub(MAX_QUEUE);
    saved.queue.drain(..extra);
}

pub fn past(store: &Store) -> TelemetryPast {
    match store.setting(PAST).ok().flatten().as_deref() {
        Some("wanted") => TelemetryPast::Wanted,
        Some("sent") => TelemetryPast::Sent,
        _ => TelemetryPast::No,
    }
}

pub fn consent(store: &Store) -> TelemetryConsent {
    store
        .json_setting(CONSENT)
        .ok()
        .flatten()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_checked() {
        assert_eq!(
            Model::of(Provider::Openrouter, "anthropic/claude-x", true).0,
            "anthropic/claude-x"
        );
        assert_eq!(
            Model::of(Provider::Custom, "anthropic/claude-x", true).0,
            "custom"
        );
        assert_eq!(
            Model::of(Provider::Venice, "my own model", true).0,
            "custom"
        );
        assert_eq!(Model::of(Provider::Venice, "llama-3", false).0, "custom");
        let tuned = "ft:gpt-4o-2024-08-06:my-org:suffix:abc123";
        assert_eq!(Model::of(Provider::Openai, tuned, true).0, "custom");
        assert!(Code::try_from("Some text".to_string()).is_err());
        assert_eq!(Code::http(429).0, "http_429");
        assert!(Version::try_from("0.2.0-beta.1".to_string()).is_ok());
        assert!(Version::try_from("C:/Users".to_string()).is_err());
        assert_eq!(Agent::of("claude-acp", false), Agent::ClaudeCode);
        assert_eq!(Agent::of("claude-acp", true), Agent::Other);
        assert_eq!(Tool::of("mcp__memory__memory_search", true), Tool::Memory);
        assert_eq!(Tool::of("mcp__files__read", false), Tool::Mcp);
    }

    /// The owner's rule: one server address, the one in `BASE_URL`, and no other domain
    /// of Henia anywhere in the core.
    #[test]
    fn the_core_knows_one_server_address() {
        let retired = [concat!("henia", ".net"), concat!("workers", ".dev")];
        let mut found = Vec::new();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut dirs = vec![root];
        while let Some(dir) = dirs.pop() {
            for entry in fs::read_dir(&dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path
                    .extension()
                    .is_some_and(|e| e == "rs" || e == "toml" || e == "md")
                {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    if retired.iter().any(|old| text.contains(old)) {
                        found.push(path.display().to_string());
                    }
                }
            }
        }
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn old_events_are_thrown_away() {
        let now = 10 * MAX_AGE_MS;
        let mut saved = Saved {
            queue: vec![
                (0, json!({ "at": now - MAX_AGE_MS - 1 })),
                (1, json!({ "at": now - 1 })),
            ],
            ..Default::default()
        };
        trim(&mut saved, now);
        assert_eq!(saved.queue.len(), 1);
        assert_eq!(saved.queue[0].0, 1);
    }

    #[test]
    fn the_ui_reports_only_its_own_events() {
        let step = Event::from_ui(
            "onboarding_step",
            &[
                ("step".into(), TelemetryValue::Text("privacy".into())),
                ("action".into(), TelemetryValue::Text("shown".into())),
                ("extra".into(), TelemetryValue::Text("C:/secret".into())),
            ],
        );
        assert_eq!(
            step,
            Some(Event::OnboardingStep {
                step: Step::Privacy,
                action: StepAction::Shown
            })
        );
        let bad = [
            ("step".into(), TelemetryValue::Text("C:/secret".into())),
            ("action".into(), TelemetryValue::Text("shown".into())),
        ];
        assert_eq!(Event::from_ui("onboarding_step", &bad), None);
        assert_eq!(
            Event::from_ui("turn_done", &[]),
            None,
            "the core counts turns itself"
        );
        let feature = [("name".into(), TelemetryValue::Text("mcp_add".into()))];
        assert_eq!(Event::from_ui("feature", &feature), None);
        let theme = [("name".into(), TelemetryValue::Text("theme_switch".into()))];
        assert!(Event::from_ui("feature", &theme).is_some());
        let error = [
            ("area".into(), TelemetryValue::Text("ui".into())),
            (
                "code".into(),
                TelemetryValue::Text("Cannot open C:/x".into()),
            ),
        ];
        assert_eq!(Event::from_ui("error", &error), None);
    }
}
