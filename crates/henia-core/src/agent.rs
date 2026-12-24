//! A session and its agent loop: ask the model, run the tools it calls, repeat
//! until it answers without calls.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::join_all;
use henia_protocol::{AutoDecider, AutoDecision, AutoOutcome, LimitWait, LimitWaitKind};
use henia_protocol::{
    Delivery, EngineKind, Event, Message, MessageOrigin, ModelInfo, PermissionDecision,
    PermissionKind, PermissionMode, PermissionRequest, PlanItem, QueuedInput, RawRequest, Role,
    SessionInfo, SessionKind, SessionSnapshot, SessionState, SystemPromptView, ToolCall,
    ToolCallKind, ToolCallMode, ToolResult, TurnEnd, UnseenResult, Usage, UsageRecord,
};
use henia_provider::{
    ChatMessage, ChatRequest, Delta, NativeTurn, Protocol, Provider, ProviderError,
};
use serde_json::{json, Value};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::app::Shared;

#[path = "agent_acp.rs"]
mod acp;
#[path = "agent_ask.rs"]
mod ask_side;
#[path = "agent_branch.rs"]
mod branch;
#[path = "agent_bridge.rs"]
mod bridge_side;
#[path = "agent_browser.rs"]
mod browser_tool;
#[path = "agent_children.rs"]
mod children_tool;
#[path = "agent_compact.rs"]
pub(crate) mod compact;
#[path = "agent_delegate.rs"]
mod delegate_tool;
#[path = "agent_evidence.rs"]
mod evidence_side;
#[path = "agent_eyes.rs"]
mod eyes_tool;
#[path = "agent_hardware.rs"]
pub(crate) mod hardware_tool;
#[path = "agent_hygiene.rs"]
mod hygiene_side;
#[path = "agent_promises.rs"]
mod promises_side;
#[path = "agent_quality.rs"]
mod quality_side;
#[path = "agent_relay.rs"]
pub(crate) mod relay;
#[path = "agent_rules.rs"]
pub(crate) mod rules_side;
#[path = "agent_text_tools.rs"]
pub(crate) mod text_tools;
#[path = "agent_tool_groups.rs"]
mod tool_groups;
#[path = "agent_vault.rs"]
mod vault_side;
#[path = "agent_wait.rs"]
mod wait_side;
#[path = "agent_web.rs"]
mod web_tool;
use crate::permissions::{self, Verdict};
use crate::tools::{self, Tool, ToolCtx, ToolKind};
use crate::{lock, new_id, now_ms, prompt, telemetry, vault};
use acp::{AgentLink, AgentTurn};

/// Old tool outputs are dropped once the context is fuller than this share of the model window.
const CONTEXT_TRIM_THRESHOLD: f64 = 0.8;
/// Window assumed when the provider does not report one.
const DEFAULT_CONTEXT_WINDOW: u32 = 128_000;
const TRIMMED_PLACEHOLDER: &str =
    "[Output removed to save context. Run the tool again if you need it.]";
const STOPPED: &str = "Stopped by the user.";
/// The longest pause between tries while the provider cannot be reached.
const OFFLINE_MAX: u64 = 120_000;

pub struct Session {
    pub id: String,
    shared: Arc<Shared>,
    data: Mutex<Data>,
    /// Held while an external agent is being started.
    connecting: tokio::sync::Mutex<()>,
    /// Subsessions and subagents started from this session.
    children: Mutex<Vec<Arc<Session>>>,
    /// Also serializes descendant admission against this session's StopAll.
    child_batches: Mutex<HashMap<String, CancellationToken>>,
    /// Woken when a queued message is to be sent now.
    urgent: tokio::sync::Notify,
    /// Woken when the user continues a limit wait early.
    resume: tokio::sync::Notify,
    /// Secrets allowed in this session and stream ends held back while scrubbing.
    vault: Mutex<vault_side::State>,
    /// Held while an external agent's call of a Henia tool runs: one at a time, as the
    /// session's own engine runs them, and one question at a time.
    bridge_lock: tokio::sync::Mutex<()>,
    /// One permission question shown at a time: there is a single answer slot, and a
    /// second question must wait rather than cancel the first.
    ask_lock: tokio::sync::Mutex<()>,
    /// `ask_owner` calls that wait for their answer, by question.
    waiting_answers: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    /// Held while an answer is taken.
    answering: Mutex<()>,
    /// Imported history is stored once, not also sent as live streamed tokens.
    importing_history: AtomicBool,
}

struct ChildBatchRegistration {
    parent: std::sync::Weak<Session>,
    id: String,
    cancel: CancellationToken,
}

impl Drop for ChildBatchRegistration {
    fn drop(&mut self) {
        if let Some(parent) = self.parent.upgrade() {
            lock(&parent.child_batches).remove(&self.id);
        }
    }
}

struct Data {
    info: SessionInfo,
    messages: Vec<Message>,
    /// Answers as a native API sent them, by message id: signed thinking and the like that
    /// the provider wants back. Never shown and not part of the message.
    native: HashMap<String, NativeTurn>,
    /// The assistant message being streamed.
    streaming: Option<Message>,
    plan: Vec<PlanItem>,
    queue: VecDeque<QueuedInput>,
    pending: Option<(PermissionRequest, oneshot::Sender<PermissionDecision>)>,
    /// Present while a turn runs.
    cancel: Option<CancellationToken>,
    last_request: Option<RawRequest>,
    last_system_sha256: Option<String>,
    /// External engine only: the running agent, user text not yet sent to it, and
    /// what it reported in the current turn.
    agent: Option<Arc<AgentLink>>,
    agent_prompt: Vec<String>,
    agent_turn: AgentTurn,
    /// The model to set on the agent when it connects.
    agent_model: Option<String>,
    agent_start_cancel: CancellationToken,
    /// Tools this session may use with Henia's engine. `None`: all of them.
    allowed_tools: Option<Vec<String>>,
    /// The last queued message that is to go now. Messages up to it are delivered at the
    /// first moment the running step allows.
    urgent_upto: Option<String>,
    /// Costs of the requests in the current turn. `None` where the cost is unknown.
    turn_costs: Vec<Option<f64>>,
    /// The tokens an agent reported for the running turn; `None` while it reported none.
    agent_usage: Option<Usage>,
    /// The last Codex running total read, with the start of the turn it was read in.
    codex_seen: Option<(u64, crate::meters::CodexTurn)>,
    /// Set by a turn that stopped at a limit, read by `run`.
    pending_limit: Option<LimitWait>,
    /// Limit pauses of this turn in a row.
    limit_attempts: u32,
    /// The service the requests of the turn go on for, once the done gate sent the agent
    /// back to work: they are counted apart from the user's own requests.
    service_purpose: Option<&'static str>,
    /// The schedule that started the current turn.
    schedule_id: Option<String>,
    /// What usage data says about the current turn.
    stats: TurnStats,
    /// The summary that stands in for the older history in requests.
    compaction: Option<henia_protocol::Compaction>,
    /// The user asked to compact while a turn ran: done before its next step.
    compact_requested: bool,
    /// The slash commands an external agent advertised, `None` until it sent its list.
    agent_commands: Option<Vec<String>>,
    /// `auto` tool call mode: the provider rejected tools or the model wrote its calls as
    /// text, so this session describes tools in the system message from now on.
    text_tools: bool,
    /// The tools as a block of the system message, as the last text mode request had it.
    tools_block: Option<henia_protocol::PromptBlock>,
    /// The environment block as the first request had it, see `prompt::keep_environment`.
    frozen_env: Option<(PermissionMode, String)>,
    /// The promises block as the first request had it.
    frozen_promises: Option<Option<henia_protocol::PromptBlock>>,
    /// Budget routing sent the last request to the cheap model: that model and its prices.
    routed: Option<(String, Option<ModelInfo>)>,
    /// The wait ends because the task moved to another engine, not because the user
    /// says the old one is free again.
    handed_off: bool,
    /// A task's chain of engines while one of its runs goes on.
    chain: Option<crate::schedule::ChainRun>,
    /// The turn's error says the engine is unavailable: sign-in, a server that is down,
    /// an agent that would not start. A task's chain goes on on its next engine.
    unavailable: bool,
    /// The hard budget the user allowed going over, as words; asked again when it changes.
    budget_allowed: Option<String>,
    /// Near a limit with "next engine": the pause goes on on the next engine.
    budget_relay: bool,
    /// Near a limit with "cheap model": every step after a turn's first goes to it.
    budget_cheap: bool,
}

/// Counts of one turn for usage data: kinds and numbers only.
#[derive(Default)]
struct TurnStats {
    started: u64,
    tools: Vec<(telemetry::Tool, u64, u64)>,
    tokens_in: u64,
    tokens_out: u64,
    queued: u64,
    send_now: u64,
    limited: bool,
}

impl TurnStats {
    fn tool(&mut self, tool: telemetry::Tool, failed: bool) {
        match self.tools.iter_mut().find(|(t, _, _)| *t == tool) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 += u64::from(failed);
            }
            None => self.tools.push((tool, 1, u64::from(failed))),
        }
    }
}

impl Session {
    pub(crate) fn new(
        shared: Arc<Shared>,
        info: SessionInfo,
        plan: Vec<PlanItem>,
        messages: Vec<Message>,
    ) -> Self {
        let compaction = compact::load(&shared.store, &info.id);
        let queue = shared.store.load_queued(&info.id).unwrap_or_default();
        let native = shared.store.native_turns(&info.id).unwrap_or_default();
        Self {
            id: info.id.clone(),
            importing_history: AtomicBool::new(false),
            shared,
            data: Mutex::new(Data {
                native,
                info,
                messages,
                streaming: None,
                plan,
                queue,
                pending: None,
                cancel: None,
                last_request: None,
                last_system_sha256: None,
                agent: None,
                agent_prompt: Vec::new(),
                agent_turn: AgentTurn::default(),
                agent_model: None,
                agent_start_cancel: CancellationToken::new(),
                allowed_tools: None,
                urgent_upto: None,
                turn_costs: Vec::new(),
                agent_usage: None,
                codex_seen: None,
                pending_limit: None,
                limit_attempts: 0,
                service_purpose: None,
                schedule_id: None,
                stats: TurnStats::default(),
                compaction,
                compact_requested: false,
                agent_commands: None,
                text_tools: false,
                tools_block: None,
                frozen_env: None,
                frozen_promises: None,
                routed: None,
                handed_off: false,
                chain: None,
                unavailable: false,
                budget_allowed: None,
                budget_relay: false,
                budget_cheap: false,
            }),
            connecting: tokio::sync::Mutex::new(()),
            children: Mutex::new(Vec::new()),
            child_batches: Mutex::default(),
            urgent: tokio::sync::Notify::new(),
            resume: tokio::sync::Notify::new(),
            vault: Mutex::default(),
            bridge_lock: tokio::sync::Mutex::new(()),
            ask_lock: tokio::sync::Mutex::new(()),
            waiting_answers: Default::default(),
            answering: Default::default(),
        }
    }

    /// Every admission locks ancestors first, so an ancestor's StopAll fences the subtree.
    fn child_admission_lineage(self: &Arc<Self>) -> Result<Vec<Arc<Session>>, String> {
        let mut lineage = vec![self.clone()];
        while let Some(id) = lineage.last().unwrap().info().parent_id {
            lineage.push(self.shared.session(&id)?);
        }
        lineage.reverse();
        Ok(lineage)
    }

    fn register_child_batch(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> Result<ChildBatchRegistration, String> {
        let lineage = self.child_admission_lineage()?;
        let mut guards: Vec<_> = lineage.iter().map(|s| lock(&s.child_batches)).collect();
        let registration = ChildBatchRegistration {
            parent: Arc::downgrade(self),
            id: new_id(),
            cancel: cancel.child_token(),
        };
        guards
            .last_mut()
            .unwrap()
            .insert(registration.id.clone(), registration.cancel.clone());
        Ok(registration)
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        // Read outside the session lock: a long history must not hold up streaming.
        let history = self.shared.store.load_events(&self.id).unwrap_or_default();
        // Live state must be at least as recent as the history it accompanies.
        let mut snapshot = self.live_snapshot();
        snapshot.history = history;
        crate::apps::settle(&mut snapshot.history);
        snapshot.forks = self
            .shared
            .store
            .forks(&self.id, &snapshot.messages)
            .unwrap_or_default();
        snapshot
    }

    pub(crate) fn live_snapshot(&self) -> SessionSnapshot {
        self.snapshot_live(true)
    }

    pub(crate) fn page_live_snapshot(&self) -> SessionSnapshot {
        self.snapshot_live(false)
    }

    fn snapshot_live(&self, include_messages: bool) -> SessionSnapshot {
        let data = lock(&self.data);
        SessionSnapshot {
            info: data.info.clone(),
            messages: if include_messages {
                data.messages.clone()
            } else {
                Vec::new()
            },
            streaming: data.streaming.clone(),
            plan: data.plan.clone(),
            queued: data.queue.iter().cloned().collect(),
            pending_permission: data.pending.as_ref().map(|(request, _)| request.clone()),
            questions: self
                .shared
                .store
                .open_questions(&self.id)
                .unwrap_or_default(),
            history: Vec::new(),
            forks: Vec::new(),
        }
    }

    pub fn info(&self) -> SessionInfo {
        lock(&self.data).info.clone()
    }

    pub fn allowed_tools(&self) -> Option<Vec<String>> {
        lock(&self.data).allowed_tools.clone()
    }

    pub(crate) fn set_allowed_tools(&self, tools: Option<Vec<String>>) {
        lock(&self.data).allowed_tools = tools;
    }

    pub(crate) fn add_child(&self, child: Arc<Session>) {
        lock(&self.children).push(child);
    }

    /// A title made by Henia (a subagent's task, an attempt, a report). The user's own
    /// title stays.
    pub fn set_title(&self, title: String) {
        if !self.info().title_by_user {
            self.update_info(|info| info.title = title);
        }
    }

    /// The user's own title. From then on no title made from the conversation replaces it.
    pub fn rename(&self, title: String) -> Result<(), String> {
        let title: String = title.trim().chars().take(200).collect();
        if title.is_empty() {
            return Err("A session needs a title.".into());
        }
        self.update_info(|info| {
            info.title = title;
            info.title_by_user = true;
        });
        Ok(())
    }

    /// The task whose run started this session.
    pub(crate) fn mark_task(&self, task_id: &str) {
        let id = task_id.to_string();
        self.update_info(|info| info.task_id = Some(id));
    }

    /// The chain of engines of a task run about to start, or `None` after it.
    pub(crate) fn set_chain(&self, chain: Option<crate::schedule::ChainRun>) {
        let mut data = lock(&self.data);
        data.chain = chain;
        data.unavailable = false;
    }

    /// Marks the turn's error as the engine being unavailable.
    pub(super) fn mark_unavailable(&self) {
        lock(&self.data).unavailable = true;
    }

    /// Keeps a subagent as a subsession of its own.
    pub fn promote(&self) -> Result<(), String> {
        if self.info().kind != SessionKind::Subagent {
            return Err("Only a subagent can be turned into a subsession.".into());
        }
        self.update_info(|info| info.kind = SessionKind::Subsession);
        Ok(())
    }

    /// Delivers the queued message `queue_id`, and those before it, at the first moment the
    /// running step allows (see `Delivery::Now`).
    pub fn send_now(self: &Arc<Self>, queue_id: &str) -> Result<(), String> {
        let cancel = {
            let mut data = lock(&self.data);
            let position = data
                .queue
                .iter()
                .position(|input| input.queue_id == queue_id)
                .ok_or("This message is no longer in the queue.")?;
            // A later message asked to go now covers the earlier ones too.
            let current = data
                .urgent_upto
                .as_ref()
                .and_then(|id| data.queue.iter().position(|i| &i.queue_id == id));
            if current.is_none_or(|current| current < position) {
                data.urgent_upto = Some(queue_id.to_string());
            }
            if data.cancel.is_none() {
                if data.info.engine.kind != EngineKind::Agent
                    && (data.info.provider_id.is_none() || data.info.model.is_none())
                {
                    return Err("Choose a provider and a model for this session first.".into());
                }
                let cancel = CancellationToken::new();
                data.cancel = Some(cancel.clone());
                Some(cancel)
            } else {
                None
            }
        };
        lock(&self.data).stats.send_now += 1;
        self.emit(Event::InputSentNow {
            queue_id: queue_id.to_string(),
        });
        self.urgent.notify_waiters();
        if let Some(cancel) = cancel {
            self.set_state(SessionState::Running, None);
            let session = self.clone();
            tokio::spawn(async move { session.run(cancel, None).await });
        }
        Ok(())
    }

    fn urgent_pending(&self) -> bool {
        lock(&self.data).urgent_upto.is_some()
    }

    /// Resolves once a queued message is to be sent now.
    async fn urgent_requested(&self) {
        loop {
            let notified = self.urgent.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.urgent_pending() {
                return;
            }
            notified.await;
        }
    }

    /// Starts a turn with `text`, or queues it behind the running one. Returns the queue id if queued.
    pub fn send_message(
        self: &Arc<Self>,
        text: String,
        delivery: Delivery,
    ) -> Result<Option<String>, String> {
        self.send_input(text, delivery, Some(MessageOrigin::User))
    }

    fn send_input(
        self: &Arc<Self>,
        text: String,
        delivery: Delivery,
        origin: Option<MessageOrigin>,
    ) -> Result<Option<String>, String> {
        let (cancel, previous) = {
            let mut data = lock(&self.data);
            if data.info.deleted_at.is_some() {
                return Err("This session was deleted.".into());
            }
            if data.cancel.is_some() {
                let input = QueuedInput {
                    queue_id: new_id(),
                    text,
                    origin,
                };
                data.queue.push_back(input.clone());
                data.stats.queued += 1;
                drop(data);
                self.shared.telemetry.record(telemetry::Event::Feature {
                    name: telemetry::Feature::Queue,
                });
                self.emit(Event::InputQueued {
                    queue_id: input.queue_id.clone(),
                    text: input.text,
                    origin: input.origin,
                });
                if delivery == Delivery::Now {
                    self.send_now(&input.queue_id)?;
                }
                return Ok(Some(input.queue_id));
            }
            let agent = data.info.engine.kind == EngineKind::Agent;
            if !agent && (data.info.provider_id.is_none() || data.info.model.is_none()) {
                return Err("Choose a provider and a model for this session first.".into());
            }
            let cancel = CancellationToken::new();
            data.cancel = Some(cancel.clone());
            (cancel, data.info.clone())
        };
        self.set_state(SessionState::Running, None);
        if let Err(error) = self.add_input_message(None, text, origin) {
            lock(&self.data).cancel = None;
            self.set_state(previous.state, previous.last_error);
            return Err(error);
        }
        let session = self.clone();
        tokio::spawn(async move { session.run(cancel, None).await });
        Ok(None)
    }

    /// Whether a turn is running or paused.
    pub fn is_busy(&self) -> bool {
        lock(&self.data).cancel.is_some()
    }

    pub(crate) fn resource_cancel(&self) -> CancellationToken {
        let data = lock(&self.data);
        data.cancel
            .clone()
            .unwrap_or_else(|| data.agent_start_cancel.clone())
    }

    /// Starts a message from a schedule, counted under that schedule. `false` if busy.
    pub(crate) fn send_scheduled(
        self: &Arc<Self>,
        text: String,
        schedule_id: &str,
    ) -> Result<bool, String> {
        if self.is_busy() {
            return Ok(false);
        }
        lock(&self.data).schedule_id = Some(schedule_id.to_string());
        if let Err(error) = self.send_message(text, Delivery::Queue) {
            lock(&self.data).schedule_id = None;
            return Err(error);
        }
        Ok(true)
    }

    /// Picks up a limit wait that was going on when the core stopped.
    pub(crate) fn resume_wait(self: &Arc<Self>, wait: LimitWait) {
        let cancel = CancellationToken::new();
        lock(&self.data).cancel = Some(cancel.clone());
        let session = self.clone();
        tokio::spawn(async move { session.run(cancel, Some(wait)).await });
    }

    fn waiting_for_limit(&self) -> bool {
        matches!(
            self.info().state,
            SessionState::WaitingForLimit | SessionState::NeedsBalance
        )
    }

    /// Ends a limit wait now; the paused turn goes on.
    pub fn continue_now(&self) -> Result<(), String> {
        if !self.waiting_for_limit() {
            return Err("This session is not waiting for a limit.".into());
        }
        self.resume.notify_one();
        Ok(())
    }

    /// Ends a limit wait without going on. A message whose turn waited for a connection
    /// and got no answer at all was never sent: it leaves the conversation, so it does not
    /// go out with the next one.
    pub fn cancel_wait(&self) -> Result<(), String> {
        if !self.waiting_for_limit() {
            return Err("This session is not waiting for a limit.".into());
        }
        let offline = self
            .info()
            .limit_wait
            .is_some_and(|w| w.kind == LimitWaitKind::Offline);
        let unsent = offline
            .then(|| {
                let mut data = lock(&self.data);
                let last = data
                    .messages
                    .last()
                    .filter(|m| m.role == Role::User)?
                    .id
                    .clone();
                data.messages.pop();
                Some(last)
            })
            .flatten();
        if let Some(id) = unsent {
            self.shared.store.delete_message(&self.id, &id)?;
            self.emit(Event::InputWithdrawn { message_id: id });
        }
        self.stop();
        Ok(())
    }

    pub fn set_auto_continue(&self, auto_continue: Option<bool>) {
        self.update_info(|info| info.auto_continue = auto_continue);
    }

    /// Notes that the turn hit a limit; `run` pauses it. Returns the marker error the turn
    /// ends with.
    fn limited(
        &self,
        kind: LimitWaitKind,
        engine: String,
        reset_at: Option<u64>,
        message: String,
    ) -> String {
        let now = self.shared.clock.now_ms();
        let attempt = {
            let mut data = lock(&self.data);
            data.limit_attempts += 1;
            data.limit_attempts
        };
        let settings = crate::app::limit_settings(&self.shared.store);
        let auto = self.info().auto_continue.unwrap_or(settings.auto_continue);
        let planned = match kind {
            LimitWaitKind::Balance => None,
            LimitWaitKind::Reset => reset_at,
            // One minute, doubling, at most half an hour.
            LimitWaitKind::Backoff => Some(now + 60_000 * 2u64.pow(attempt.min(6) - 1).min(30)),
            // Five seconds, doubling, at most two minutes: each try is one request.
            LimitWaitKind::Offline => {
                Some(now + (5_000 * 2u64.pow(attempt.min(6) - 1)).min(OFFLINE_MAX))
            }
        };
        if let (Some(at), LimitWaitKind::Reset) = (planned, kind) {
            lock(&self.shared.engine_waits).insert(engine.clone(), at);
        }
        let max_wait = u64::from(settings.max_wait_minutes) * 60_000;
        // A lost connection always comes back by itself: it is tried again whatever the
        // settings for limits say. A limit is tried again by itself a few times only: each
        // try sends the whole request (a CLI agent's prompt) once more.
        let tries_left = attempt <= settings.max_attempts.max(1);
        let until = planned.filter(|at| {
            kind == LimitWaitKind::Offline || (auto && tries_left && *at <= now + max_wait)
        });
        lock(&self.data).pending_limit = Some(LimitWait {
            kind,
            engine,
            until,
            attempt,
            message,
        });
        "limit".into()
    }

    /// Pauses the turn for a limit: the state says so and the clients hear of it.
    fn pause(&self, wait: &LimitWait) {
        {
            let mut data = lock(&self.data);
            data.streaming = None;
            data.pending = None;
        }
        let state = match wait.kind {
            LimitWaitKind::Balance => SessionState::NeedsBalance,
            _ => SessionState::WaitingForLimit,
        };
        self.update_info(|info| {
            info.state = state;
            info.limit_wait = Some(wait.clone());
        });
        if wait.kind != LimitWaitKind::Offline {
            lock(&self.data).stats.limited = true;
            self.shared.telemetry.record(telemetry::Event::Feature {
                name: telemetry::Feature::LimitWait,
            });
        }
        self.emit(Event::TurnPaused { wait: wait.clone() });
    }

    /// Waits out a limit. `true` to go on with the turn, `false` when it was cancelled.
    async fn wait_for_limit(&self, wait: LimitWait, cancel: &CancellationToken) -> bool {
        let clock = self.shared.clock.clone();
        let resumed = tokio::select! {
            _ = async {
                match wait.until {
                    Some(at) => clock.sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => Some(false),
            _ = self.resume.notified() => Some(true),
            _ = cancel.cancelled() => None,
        };
        self.update_info(|info| info.limit_wait = None);
        match resumed {
            Some(manual) => {
                // The user asks to try now: the shared wait for this engine is over too.
                let (handed_off, chained) = {
                    let mut data = lock(&self.data);
                    (std::mem::take(&mut data.handed_off), data.chain.is_some())
                };
                if manual && !handed_off {
                    lock(&self.shared.engine_waits).remove(&wait.engine);
                }
                // A task's chain moved on by itself; its handoff line says where.
                self.emit(Event::TurnResumed {
                    manual: manual && !(handed_off && chained),
                });
                true
            }
            None => false,
        }
    }

    pub fn cancel_queued(&self, queue_id: &str) -> Result<(), String> {
        let mut data = lock(&self.data);
        let position = data
            .queue
            .iter()
            .position(|input| input.queue_id == queue_id)
            .ok_or("This message is no longer in the queue.")?;
        data.queue.remove(position);
        drop(data);
        self.emit(Event::InputCancelled {
            queue_id: queue_id.to_string(),
        });
        self.reopen_question(queue_id);
        Ok(())
    }

    /// Stops this turn and its subagents. Persistent subsessions have their own Stop.
    pub fn stop(&self) {
        lock(&self.data).agent_start_cancel.cancel();
        if let Some(cancel) = &lock(&self.data).cancel {
            cancel.cancel();
        }
        let children = lock(&self.children).clone();
        for child in children {
            if child.info().kind == SessionKind::Subagent {
                child.stop();
            }
        }
    }

    pub fn resolve_permission(
        &self,
        request_id: &str,
        decision: PermissionDecision,
    ) -> Result<(), String> {
        let mut data = lock(&self.data);
        match data.pending.take() {
            Some((request, answer)) if request.request_id == request_id => {
                let mode = data.info.permission_mode;
                drop(data);
                let decided = match &decision {
                    PermissionDecision::AllowOnce => telemetry::Decision::Once,
                    PermissionDecision::AllowAlways { .. } => telemetry::Decision::Always,
                    PermissionDecision::Deny => telemetry::Decision::Deny,
                    PermissionDecision::Modify { .. } => telemetry::Decision::Edited,
                };
                self.shared.telemetry.record(telemetry::Event::Permission {
                    mode,
                    tool: self.permission_tool(&request.tool, request.kind),
                    decision: decided,
                });
                let _ = answer.send(decision);
                Ok(())
            }
            other => {
                data.pending = other;
                Err("This permission request is no longer waiting for an answer.".into())
            }
        }
    }

    /// The kind of tool a permission question is about. An external agent's request names
    /// its tool in its own words, so only the kind of request counts for it.
    pub(crate) fn permission_tool(&self, tool: &str, kind: PermissionKind) -> telemetry::Tool {
        match (self.tool_kind(tool), kind) {
            (telemetry::Tool::Other, PermissionKind::Command) => telemetry::Tool::Shell,
            (telemetry::Tool::Other, PermissionKind::Edit | PermissionKind::Scope) => {
                telemetry::Tool::Edit
            }
            (telemetry::Tool::Other, PermissionKind::ReadOutside) => telemetry::Tool::Read,
            (telemetry::Tool::Other, PermissionKind::Site) => telemetry::Tool::Browser,
            (known, _) => known,
        }
    }

    fn record_auto(&self, tool: telemetry::Tool, allowed: bool) {
        self.shared.telemetry.record(telemetry::Event::Permission {
            mode: PermissionMode::Auto,
            tool,
            decision: if allowed {
                telemetry::Decision::AutoAllowed
            } else {
                telemetry::Decision::AutoAsked
            },
        });
    }

    /// A child's mode can never be wider than its parent's.
    pub fn set_permission_mode(&self, mode: PermissionMode) -> Result<(), String> {
        if let Some(parent_id) = self.info().parent_id {
            let parent = self.shared.session(&parent_id)?.info().permission_mode;
            if crate::delegate::narrower(mode, parent) != mode {
                return Err(format!(
                    "This session was started from another one and may not get more rights than it ({parent:?})."
                ));
            }
        }
        self.update_info(|info| info.permission_mode = mode);
        Ok(())
    }

    pub fn set_model(&self, provider_id: String, model: String, model_info: Option<ModelInfo>) {
        self.update_info(|info| {
            info.provider_id = Some(provider_id);
            info.model = Some(model);
            info.context_limit = model_info.as_ref().and_then(|m| m.context_length);
            info.model_info = model_info;
        });
    }

    /// The system message as the next request would send it.
    pub fn system_prompt(&self) -> Result<SystemPromptView, String> {
        let (project, mode, last) = {
            let data = lock(&self.data);
            if data.info.engine.kind == EngineKind::Agent {
                let name = data
                    .info
                    .engine
                    .agent_name
                    .clone()
                    .unwrap_or_else(|| "The agent".into());
                return Err(format!(
                    "{name} builds its own system prompt. Henia does not see it and cannot change it."
                ));
            }
            (
                PathBuf::from(&data.info.project_path),
                data.info.permission_mode,
                data.last_system_sha256.clone(),
            )
        };
        let mut blocks = self.prompt_blocks(&project, mode)?;
        if self.text_mode() {
            blocks.extend(lock(&self.data).tools_block.clone());
        }
        Ok(prompt::view(blocks, last))
    }

    /// The visible blocks of the system message: base, project instructions, the skills
    /// index and the environment.
    fn prompt_blocks(
        &self,
        project: &std::path::Path,
        mode: PermissionMode,
    ) -> Result<Vec<henia_protocol::PromptBlock>, String> {
        let base = self.shared.base_prompt()?;
        let mut blocks = prompt::build(&base, project, mode);
        for block in self.project_blocks(project, &base) {
            blocks.insert(blocks.len() - 1, block);
        }
        let skills =
            crate::skills::list_local(&self.shared.data_dir, Some(project), &self.shared.store);
        if let Some(block) = crate::skills::index_block(&skills) {
            blocks.insert(blocks.len() - 1, block);
        }
        if let Some(block) = crate::memory::block(&self.shared) {
            blocks.insert(blocks.len() - 1, block);
        }
        prompt::keep_environment(&mut blocks, &mut lock(&self.data).frozen_env, mode);
        Ok(blocks)
    }

    /// The engines the session runs on for its budget: its own, then a task run's chain,
    /// else the engines the user set to go on with at a limit.
    pub(crate) fn budget_engines(&self) -> crate::budget::Engines {
        let (current, current_label, _) = self.engine_now();
        let chain = lock(&self.data)
            .chain
            .as_ref()
            .map(|c| c.targets.clone())
            .unwrap_or_else(|| crate::engines::settings(&self.shared.store).relay_order);
        crate::budget::Engines {
            current,
            current_label,
            chain,
        }
    }

    /// The budget line, when there is data for one. It goes at the end of the request, not
    /// into the system message: it changes from one request to the next, and anything that
    /// changes before the conversation keeps the provider from reusing its cached prefix.
    fn budget_note(&self) -> Option<String> {
        let report = crate::budget::session_report(&self.shared, self).ok()?;
        Some(format!(
            "[Henia status, not a request from the user] {}",
            report.line?
        ))
    }

    /// Before a request: tells the agent and the user once when a limit or the budget is
    /// near, acts as the user set for that, and asks before going over a hard budget.
    /// `Some` is the marker error of a pause.
    async fn budget_gate(&self, cancel: &CancellationToken) -> Result<Option<String>, String> {
        use henia_protocol::{BudgetNoticeKind, NearLimitAction};
        let report = crate::budget::session_report(&self.shared, self)?;
        let policy = report.policy.clone();
        lock(&self.data).budget_cheap = report.near && policy.near_limit == NearLimitAction::Cheap;
        let mut limit_crossed = None;
        for notice in crate::budget::new_notices(&self.shared.store, &report) {
            if notice.kind == BudgetNoticeKind::LimitNear {
                limit_crossed = Some(notice.resets_at);
            }
            self.emit(Event::BudgetNotice { notice });
        }
        if report.over {
            let budget = crate::budget::budget_text(&policy);
            let allowed = lock(&self.data).budget_allowed.as_deref() == Some(budget.as_str());
            if !allowed {
                if lock(&self.data).schedule_id.is_some() {
                    return Err(format!(
                        "The task stopped at the session budget of {budget}. Raise the budget or run it by hand to go over it."
                    ));
                }
                self.ask_budget(&budget, cancel).await?;
                lock(&self.data).budget_allowed = Some(budget);
            }
        }
        let Some(resets_at) = limit_crossed else {
            return Ok(None);
        };
        let (engine, label, _) = self.engine_now();
        match policy.near_limit {
            NearLimitAction::Pause => {
                let Some(until) = resets_at.filter(|at| *at > self.shared.clock.now_ms()) else {
                    return Ok(None);
                };
                Ok(Some(self.budget_pause(
                    engine,
                    Some(until),
                    format!("{label} is near its limit: big work waits for the reset."),
                )))
            }
            NearLimitAction::NextEngine => {
                let next = report.engines.iter().skip(1).any(|e| e.out_until.is_none());
                if !next {
                    return Ok(None);
                }
                lock(&self.data).budget_relay = true;
                Ok(Some(self.budget_pause(
                    engine,
                    None,
                    format!("{label} is near its limit: the session goes on on the next engine."),
                )))
            }
            NearLimitAction::Notify | NearLimitAction::Cheap => Ok(None),
        }
    }

    /// A pause the budget asked for: like a limit, but the engine is not marked as limited
    /// for the other sessions.
    fn budget_pause(&self, engine: String, until: Option<u64>, message: String) -> String {
        let mut data = lock(&self.data);
        data.limit_attempts += 1;
        let attempt = data.limit_attempts;
        data.pending_limit = Some(LimitWait {
            kind: LimitWaitKind::Reset,
            engine,
            until,
            attempt,
            message,
        });
        "limit".into()
    }

    /// Asks the user before a request that goes over the hard budget.
    async fn ask_budget(&self, budget: &str, cancel: &CancellationToken) -> Result<(), String> {
        match self
            .ask_once(
                PermissionKind::Budget,
                crate::budget::NAME,
                String::new(),
                budget,
                cancel,
            )
            .await?
        {
            true => Ok(()),
            false => Err(format!(
                "Stopped at the session budget of {budget}: the user did not allow going over it."
            )),
        }
    }

    /// One question to the user that "always" cannot answer. `true` when allowed.
    async fn ask_once(
        &self,
        kind: PermissionKind,
        tool: &str,
        call_id: String,
        command: &str,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let request = PermissionRequest {
            request_id: new_id(),
            call_id,
            tool: tool.into(),
            kind,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: false,
            command: Some(command.to_string()),
            path: None,
            title: None,
            scope: None,
            secret: None,
            removal: None,
        };
        // One question at a time: the answer slot is shared with an external agent's.
        let _one_at_a_time = tokio::select! {
            turn = self.ask_lock.lock() => turn,
            _ = cancel.cancelled() => return Err(STOPPED.into()),
        };
        let (answer, answered) = oneshot::channel();
        lock(&self.data).pending = Some((request.clone(), answer));
        self.set_state(SessionState::WaitingForUser, None);
        self.emit(Event::PermissionRequested { request });
        let decision = tokio::select! {
            decision = answered => decision.ok(),
            _ = cancel.cancelled() => None,
        };
        lock(&self.data).pending = None;
        self.set_state(SessionState::Running, None);
        match decision {
            None => Err(STOPPED.into()),
            Some(PermissionDecision::AllowOnce | PermissionDecision::AllowAlways { .. }) => {
                Ok(true)
            }
            // There is no command to edit: a changed one is not agreement.
            Some(PermissionDecision::Deny | PermissionDecision::Modify { .. }) => Ok(false),
        }
    }

    pub fn last_request(&self) -> Option<RawRequest> {
        lock(&self.data).last_request.clone()
    }

    /// Records the event where it belongs and sends it to the clients, without any secret.
    fn emit(&self, event: Event) {
        for event in self.scrub_event(event) {
            self.emit_clean(event);
        }
    }

    fn emit_clean(&self, event: Event) {
        if !self.importing_history.load(Ordering::Relaxed) {
            self.evidence_see(&event);
        }
        if let Event::PlanUpdated { plan } = &event {
            let mut data = lock(&self.data);
            data.plan = plan.clone();
            let _ = self.shared.store.save_session(&data.info, &data.plan);
        }
        // Streaming fragments are not kept: the finished message and result are.
        let fragment = matches!(
            event,
            Event::TextDelta { .. } | Event::ReasoningDelta { .. } | Event::ToolCallOutput { .. }
        );
        let question = matches!(
            event,
            Event::QuestionAsked { .. } | Event::QuestionClosed { .. }
        );
        if !fragment && !question {
            let _ = self.shared.store.append_event(&self.id, &event);
        }
        if !self.importing_history.load(Ordering::Relaxed) {
            if !fragment {
                self.shared.diagnostics.event(&event, &self.id);
            }
            if crate::push::concerns(&event) {
                crate::push::on_event(&self.shared, &self.info(), &event);
            }
            let _ = self.shared.events.send((self.id.clone(), event));
        }
    }

    /// Archives, deletes or brings back the session (`archived_at`, `deleted_at`). Its time
    /// stays as it was, so a restored session keeps its place in the list.
    pub(crate) fn mark(&self, change: impl FnOnce(&mut SessionInfo)) {
        let info = {
            let mut data = lock(&self.data);
            change(&mut data.info);
            let _ = self.shared.store.save_session(&data.info, &data.plan);
            data.info.clone()
        };
        self.emit(Event::SessionUpdated { session: info });
    }

    /// Ends the external agent of a session being deleted.
    pub(crate) async fn shut_agent(&self) {
        let link = lock(&self.data).agent.clone();
        if let Some(link) = link {
            self.drop_agent(&link).await;
        }
    }

    /// Forgets a child that was purged.
    pub(crate) fn remove_child(&self, id: &str) {
        lock(&self.children).retain(|c| c.id != id);
    }

    /// Lists the session in a project group. Its time stays as it was: moving a session
    /// is not working on it, so it keeps its place in the list.
    pub(crate) fn set_group(&self, group_id: Option<String>) {
        let info = {
            let mut data = lock(&self.data);
            data.info.group_id = group_id;
            let _ = self.shared.store.save_session(&data.info, &data.plan);
            data.info.clone()
        };
        self.emit(Event::SessionUpdated { session: info });
    }

    /// The folders besides the project the session may work in: the ones the user added
    /// and the session's own attachments.
    pub(crate) fn roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = lock(&self.data)
            .info
            .extra_roots
            .iter()
            .map(PathBuf::from)
            .collect();
        roots.push(crate::attachments::folder(&self.shared.data_dir, &self.id));
        roots
    }

    /// Sets the extra folders. Each must be an existing folder given in full; the project
    /// and repeats are left out.
    pub fn set_extra_roots(&self, roots: Vec<String>) -> Result<(), String> {
        let project = PathBuf::from(&self.info().project_path);
        let mut kept: Vec<String> = Vec::new();
        for root in roots {
            let path = PathBuf::from(root.trim());
            if !path.is_absolute() || !path.is_dir() {
                return Err(format!("{} is not a folder.", path.display()));
            }
            let text = path.display().to_string();
            if path != project && !kept.contains(&text) {
                kept.push(text);
            }
        }
        self.update_info(|info| info.extra_roots = kept);
        Ok(())
    }

    fn update_info(&self, change: impl FnOnce(&mut SessionInfo)) {
        let state_changed;
        let mut waits_for_user = None;
        let info = {
            let mut data = lock(&self.data);
            let before = data.info.state;
            change(&mut data.info);
            state_changed = before != data.info.state;
            if state_changed && data.info.state == SessionState::WaitingForUser {
                waits_for_user = data.schedule_id.clone();
            }
            data.info.updated_at = now_ms().max(data.info.updated_at.saturating_add(1));
            let _ = self.shared.store.save_session(&data.info, &data.plan);
            data.info.clone()
        };
        let title = info.title.clone();
        self.emit(Event::SessionUpdated { session: info });
        if state_changed {
            self.shared.summary_changed(&self.id);
        }
        if let Some(schedule_id) = waits_for_user {
            crate::schedule::needs_user(&self.shared, &schedule_id, &self.id, &title);
        }
    }

    fn set_state(&self, state: SessionState, error: Option<String>) {
        self.update_info(|info| {
            info.state = state;
            info.last_error = error;
            // The next turn is on: the result of the one before is no longer news.
            if state == SessionState::Running {
                info.unseen = None;
            }
        });
    }

    /// The user looked at the result of the turn that ended at `at`; a later one stays
    /// unseen. The session did not change: it keeps its place in the list.
    pub(crate) fn result_seen(&self, at: u64) {
        let info = {
            let mut data = lock(&self.data);
            if data.info.unseen.as_ref().is_none_or(|u| u.at > at) {
                return;
            }
            data.info.unseen = None;
            let _ = self.shared.store.save_session(&data.info, &data.plan);
            data.info.clone()
        };
        self.emit(Event::SessionUpdated { session: info });
    }

    fn append(&self, message: Message) -> Result<(), String> {
        let message = self.scrub_message(message);
        self.shared.store.append_message(&self.id, &message)?;
        lock(&self.data).messages.push(message);
        Ok(())
    }

    fn add_user_message(&self, queue_id: Option<String>, text: String) -> Result<(), String> {
        self.add_input_message(queue_id, text, Some(MessageOrigin::User))
    }

    fn add_input_message(
        &self,
        queue_id: Option<String>,
        text: String,
        origin: Option<MessageOrigin>,
    ) -> Result<(), String> {
        if self.info().engine.kind == EngineKind::Agent {
            self.finish_agent_message()?;
        }
        let message = Message {
            role: Role::User,
            text,
            origin,
            ..blank_message(new_id())
        };
        let first = {
            let mut data = lock(&self.data);
            if data.info.engine.kind == EngineKind::Agent {
                data.agent_prompt.push(message.text.clone());
            }
            data.messages.is_empty()
        };
        self.append(message.clone())?;
        if let Some(queue_id) = &queue_id {
            self.shared.store.question_delivered(queue_id)?;
        }
        if first
            && !matches!(message.origin, Some(MessageOrigin::ChildReport { .. }))
            && !self.info().title_by_user
        {
            // Without the values of secrets first: one cut in two is not recognised.
            let text = self
                .shared
                .vault
                .scrubber()
                .scrub(&message.text)
                .into_owned();
            let title: String = text.trim().chars().take(60).collect();
            self.update_info(|info| info.title = title);
        }
        self.emit(Event::InputDelivered { queue_id, message });
        Ok(())
    }

    /// Runs turns until one ends with nothing queued behind it.
    /// `waiting` starts with a limit wait carried over from before a restart.
    async fn run(self: Arc<Self>, cancel: CancellationToken, mut waiting: Option<LimitWait>) {
        // A turn carried over from before a restart: what it did until then is not known.
        self.evidence_resumed(waiting.is_some());
        loop {
            let mut usage = Usage::default();
            lock(&self.data).agent_usage = None;
            if waiting.is_none() {
                lock(&self.data).stats = TurnStats {
                    started: now_ms(),
                    ..Default::default()
                };
                self.gate_start();
                let session = self.clone();
                let _ = tokio::task::spawn_blocking(move || session.evidence_start()).await;
            }
            let go_on = match waiting.take() {
                Some(wait) => self.wait_for_limit(wait, &cancel).await,
                None => true,
            };
            let result = match go_on {
                false => Ok(TurnEnd::Stopped),
                true => {
                    self.set_state(SessionState::Running, None);
                    if self.is_agent() {
                        // An agent runs its own loop: the budget is looked at once a turn.
                        match self.budget_gate(&cancel).await {
                            Ok(Some(paused)) => Err(paused),
                            Err(error) => Err(error),
                            Ok(None) => self.agent_turn(&cancel).await,
                        }
                    } else {
                        self.turn(&cancel, &mut usage).await
                    }
                }
            };
            // A limit pauses the turn instead of ending it: same history, the unfinished
            // step is asked again, finished tool calls are not run again.
            // Taken first: the lock must not be held while pausing.
            let paused = lock(&self.data).pending_limit.take();
            let paused = paused.or_else(|| self.unavailable_wait(&result, &cancel));
            if let Some(mut wait) = paused {
                if !cancel.is_cancelled() {
                    // A task's chain goes on on its next engine: the turn waits for that,
                    // not for the old engine's own retry.
                    let next = self.chain_next(&wait);
                    if next.is_some() {
                        wait.until = None;
                    }
                    self.pause(&wait);
                    match next {
                        Some((target, cause)) => self.chain_switch(target, cause),
                        None => self.relay_on_pause(&wait),
                    }
                    waiting = Some(wait);
                    continue;
                }
            }
            lock(&self.data).unavailable = false;
            lock(&self.data).limit_attempts = 0;
            lock(&self.data).service_purpose = None;
            let result = match (result, self.quality_failure()) {
                (Ok(TurnEnd::Finished), Some(message)) => Err(message),
                (result, _) => result,
            };
            let (reason, error) = match result {
                Ok(reason) => (reason, None),
                Err(message) => (TurnEnd::Error, Some(message)),
            };
            {
                let mut data = lock(&self.data);
                data.streaming = None;
                data.pending = None;
                data.agent_prompt.clear();
            }
            if let Some(message) = &error {
                self.emit(Event::Error {
                    message: message.clone(),
                });
            }
            let cost = {
                let costs = std::mem::take(&mut lock(&self.data).turn_costs);
                costs.iter().copied().sum::<Option<f64>>()
            };
            // An agent's tokens are what it reported; nothing reported is not zero.
            let (usage, usage_known) = if self.is_agent() {
                match lock(&self.data).agent_usage.take() {
                    Some(reported) => (reported, true),
                    None => (Usage::default(), false),
                }
            } else {
                (usage, true)
            };
            let session = self.clone();
            let evidence =
                tokio::task::spawn_blocking(move || session.evidence_finish(reason, cost))
                    .await
                    .ok()
                    .flatten();
            let unseen = (reason != TurnEnd::Stopped && self.info().kind != SessionKind::Subagent)
                .then(|| UnseenResult {
                    at: now_ms(),
                    outcome: evidence.as_ref().map(|e| e.outcome),
                });
            self.emit(Event::TurnFinished {
                reason,
                usage,
                cost,
                usage_known,
                evidence,
            });
            self.record_turn(reason);
            self.quality_turn_ended();
            crate::merge_queue::turn_ended(&self.shared, &self.info(), reason);
            let state = match reason {
                TurnEnd::Finished => SessionState::Done,
                TurnEnd::Stopped => SessionState::Idle,
                TurnEnd::Error => SessionState::Error,
            };
            self.update_info(|info| {
                info.state = state;
                info.last_error = error.clone();
                info.unseen = unseen;
            });
            if reason == TurnEnd::Error {
                let _ = self.report_parent_attention(
                    error.as_deref().unwrap_or("The child ended with an error."),
                );
            }

            // Input that arrived while the turn was finishing starts the next turn.
            // After a stop or an error the queue is dropped instead.
            let mut ended = None;
            let dropped: Vec<QueuedInput> = {
                let mut data = lock(&self.data);
                if reason == TurnEnd::Finished && !data.queue.is_empty() {
                    continue;
                }
                data.cancel = None;
                data.urgent_upto = None;
                if let Some(schedule_id) = data.schedule_id.take() {
                    data.chain = None;
                    let answer = data
                        .messages
                        .iter()
                        .rev()
                        .find(|m| m.role == Role::Assistant && !m.text.trim().is_empty())
                        .map(|m| m.text.clone())
                        .unwrap_or_default();
                    ended = Some((schedule_id, answer));
                }
                data.queue.drain(..).collect()
            };
            if let Some((schedule_id, answer)) = ended {
                let label = self.engine_now().1;
                crate::schedule::run_ended(
                    &self.shared,
                    &schedule_id,
                    &self.id,
                    &label,
                    reason,
                    error.as_deref(),
                    &answer,
                );
            }
            self.shared.schedules_changed.notify_one();
            for input in dropped {
                self.emit(Event::InputCancelled {
                    queue_id: input.queue_id.clone(),
                });
                self.reopen_question(&input.queue_id);
            }
            self.arm_agent_idle_cleanup();
            return;
        }
    }

    /// Usage data of the turn that just ended: one `turn_done` and a `tool_use` per kind.
    fn record_turn(&self, reason: TurnEnd) {
        let telemetry = &self.shared.telemetry;
        if !telemetry.is_on() {
            return;
        }
        let stats = std::mem::take(&mut lock(&self.data).stats);
        let (engine, _, provider, model) = self.shared.telemetry_engine(&self.info());
        let outcome = match reason {
            TurnEnd::Finished => telemetry::Outcome::Ok,
            _ if stats.limited => telemetry::Outcome::Limit,
            TurnEnd::Stopped => telemetry::Outcome::Stopped,
            TurnEnd::Error => telemetry::Outcome::Error,
        };
        telemetry.record(telemetry::Event::TurnDone {
            engine,
            provider,
            model,
            seconds: now_ms().saturating_sub(stats.started) / 1000,
            tool_calls: stats.tools.iter().map(|(_, count, _)| count).sum(),
            tokens_in: stats.tokens_in,
            tokens_out: stats.tokens_out,
            outcome,
            queued: stats.queued,
            send_now: stats.send_now,
        });
        for (tool, count, failed) in stats.tools {
            telemetry.record(telemetry::Event::ToolUse {
                tool,
                count,
                failed,
            });
        }
    }

    /// The kind of a tool by the name the model used.
    fn tool_kind(&self, name: &str) -> telemetry::Tool {
        let memory = self
            .shared
            .mcp
            .find(name)
            .is_some_and(|(id, _)| id == crate::memory::SERVER_ID);
        telemetry::Tool::of(name, memory)
    }

    fn record_error(&self, area: telemetry::Area, code: telemetry::Code) {
        self.shared
            .telemetry
            .record(telemetry::Event::Error { area, code });
    }

    async fn turn(
        self: &Arc<Self>,
        cancel: &CancellationToken,
        usage: &mut Usage,
    ) -> Result<TurnEnd, String> {
        let mut hook_rounds = 0;
        loop {
            self.deliver_queue()?;
            self.manage_context(cancel).await?;
            if let Some(paused) = self.budget_gate(cancel).await? {
                return Err(paused);
            }
            // Another session already waits for this provider's limit: wait with it.
            let engine = format!("provider:{}", self.info().provider_id.unwrap_or_default());
            let shared_wait = lock(&self.shared.engine_waits).get(&engine).copied();
            if let Some(until) = shared_wait.filter(|at| *at > self.shared.clock.now_ms()) {
                let message = "Another session hit this provider's limit.".to_string();
                return Err(self.limited(LimitWaitKind::Reset, engine, Some(until), message));
            }
            let text_mode = self.text_mode();
            let work = match self
                .shared
                .pool
                .acquire_resource(&self.id, crate::resource::Kind::Work, cancel)
                .await
            {
                Ok(work) => work,
                Err(_) if cancel.is_cancelled() => return Ok(TurnEnd::Stopped),
                Err(error) => return Err(error),
            };
            let (provider, body, note) = self.build_request(text_mode)?;
            let native_api = provider.protocol(body["model"].as_str().unwrap_or_default())
                != Protocol::ChatCompletions;
            // Calls written as text are read out of the answer; the tags are never shown.
            let mut filter =
                (self.tool_mode() != ToolCallMode::Native).then(text_tools::StreamFilter::default);

            let message_id = new_id();
            lock(&self.data).streaming = Some(Message {
                role: Role::Assistant,
                ..blank_message(message_id.clone())
            });
            self.emit(Event::MessageStarted {
                message_id: message_id.clone(),
            });
            let mut on_delta = |delta: Delta<'_>| {
                let event = {
                    let mut data = lock(&self.data);
                    let Some(streaming) = data.streaming.as_mut() else {
                        return;
                    };
                    match delta {
                        Delta::Text(text) => {
                            let text = match filter.as_mut() {
                                Some(filter) => filter.push(text),
                                None => text.to_string(),
                            };
                            if text.is_empty() {
                                return;
                            }
                            let offset = streaming.text.len() as u64;
                            streaming.text.push_str(&text);
                            Event::TextDelta {
                                offset: Some(offset),
                                message_id: message_id.clone(),
                                text,
                            }
                        }
                        Delta::Reasoning(text) => {
                            let offset = streaming.reasoning.len() as u64;
                            streaming.reasoning.push_str(text);
                            Event::ReasoningDelta {
                                offset: Some(offset),
                                message_id: message_id.clone(),
                                text: text.to_string(),
                            }
                        }
                    }
                };
                self.emit(event);
            };
            let result = tokio::select! {
                result = provider.stream_chat(&body, &mut on_delta) => Some(result),
                _ = cancel.cancelled() => None,
                // A message sent now cuts the answer off; the next request carries it.
                _ = self.urgent_requested() => {
                    let message = lock(&self.data).streaming.take();
                    if let Some(message) = message.filter(|m| !m.text.is_empty() || !m.reasoning.is_empty()) {
                        self.append(message)?;
                    }
                    continue;
                }
            };
            drop(work);
            let mut message = lock(&self.data)
                .streaming
                .take()
                .unwrap_or_else(|| blank_message(message_id.clone()));
            if let Some(rest) = filter.as_mut().map(text_tools::StreamFilter::finish) {
                if !rest.is_empty() {
                    let offset = message.text.len() as u64;
                    message.text.push_str(&rest);
                    self.emit(Event::TextDelta {
                        offset: Some(offset),
                        message_id: message_id.clone(),
                        text: rest,
                    });
                }
            }
            let completion = match result {
                Some(Ok(completion)) => completion,
                // Stopped or failed mid-stream: keep the text that did arrive.
                interrupted => {
                    if !message.text.is_empty() {
                        self.append(message)?;
                    }
                    let engine =
                        format!("provider:{}", self.info().provider_id.unwrap_or_default());
                    return match interrupted {
                        Some(Err(ProviderError::RateLimited { message, reset_at })) => {
                            let kind = if reset_at.is_some() {
                                LimitWaitKind::Reset
                            } else {
                                LimitWaitKind::Backoff
                            };
                            Err(self.limited(kind, engine, reset_at, message))
                        }
                        // No connection: the turn waits and tries again by itself.
                        Some(Err(ProviderError::Unreachable(message))) => {
                            Err(self.limited(LimitWaitKind::Offline, engine, None, message))
                        }
                        // Blocks of earlier answers the provider does not take back (another
                        // account's key, say): the conversation goes on without them.
                        Some(Err(ProviderError::BadRequest(reason)))
                            if native_api
                                && henia_provider::rejects_native_turns(&reason)
                                && !lock(&self.data).native.is_empty() =>
                        {
                            lock(&self.data).native.clear();
                            self.shared.store.clear_native_turns(&self.id)?;
                            continue;
                        }
                        // `auto`: a provider that rejects tools gets them as text, once.
                        Some(Err(ProviderError::BadRequest(reason)))
                            if !text_mode
                                && !native_api
                                && body.get("tools").is_some()
                                && text_tools::rejects_tools(&reason)
                                && self.tool_mode() == ToolCallMode::Auto =>
                        {
                            lock(&self.data).text_tools = true;
                            continue;
                        }
                        Some(Err(ProviderError::NoBalance)) => Err(self.limited(
                            LimitWaitKind::Balance,
                            engine,
                            None,
                            ProviderError::NoBalance.to_string(),
                        )),
                        Some(Err(error)) => {
                            self.record_error(telemetry::Area::Provider, provider_code(&error));
                            if provider_unavailable(&error) {
                                self.mark_unavailable();
                            }
                            Err(error.to_string())
                        }
                        _ => Ok(TurnEnd::Stopped),
                    };
                }
            };

            message.tool_calls = completion.tool_calls.clone();
            // Read only from an answer without native calls: a model that calls natively
            // and quotes a tag (from a page, say) is not writing calls as text.
            if filter.is_some()
                && completion.tool_calls.is_empty()
                && completion.text.contains(text_tools::OPEN)
            {
                let (visible, parsed) = text_tools::parse(&completion.text);
                // In text mode every tag is a call, a broken one goes back to the model. A
                // native answer counts as calls only when every tag is a sound call of a tool
                // that was offered: a model may just be writing about the format.
                if text_mode || text_tools::all_known(&parsed, &body) {
                    message.text = visible;
                    message
                        .tool_calls
                        .extend(parsed.into_iter().map(|p| text_tools::to_call(p, new_id())));
                    lock(&self.data).text_tools = true;
                } else {
                    // Prose after all: the user gets the text the filter held back.
                    if let Some(rest) = completion.text.strip_prefix(message.text.as_str()) {
                        if !rest.is_empty() {
                            let offset = message.text.len() as u64;
                            self.emit(Event::TextDelta {
                                offset: Some(offset),
                                message_id: message_id.clone(),
                                text: rest.to_string(),
                            });
                        }
                    }
                    message.text = completion.text.clone();
                }
            }
            let calls = message.tool_calls.clone();
            if !message.text.is_empty() || !calls.is_empty() {
                // Calls read out of the text are not in the provider's own answer.
                if !text_mode && calls.len() == completion.tool_calls.len() {
                    self.keep_native(&message.id, completion.native.as_ref(), note)?;
                }
                self.append(message)?;
            }
            self.record_request(&completion);
            self.count_usage(completion.usage, usage);

            if calls.is_empty() {
                if lock(&self.data).queue.is_empty() {
                    if let Some(feedback) = self.turn_end_hooks(&mut hook_rounds, cancel).await {
                        self.evidence_feedback(&feedback);
                        self.add_user_message(None, feedback)?;
                        continue;
                    }
                    if cancel.is_cancelled() {
                        return Ok(TurnEnd::Stopped);
                    }
                    return Ok(TurnEnd::Finished);
                }
                continue;
            }
            self.run_tools(&message_id, &calls, cancel).await?;
            if cancel.is_cancelled() {
                return Ok(TurnEnd::Stopped);
            }
        }
    }

    /// Keeps the answer as the provider sent it, for the next requests. One that holds the
    /// value of a secret is not kept: it cannot be changed, and must not be stored.
    fn keep_native(
        &self,
        message_id: &str,
        turn: Option<&NativeTurn>,
        note: Option<String>,
    ) -> Result<(), String> {
        let Some(turn) = turn else {
            return Ok(());
        };
        let turn = NativeTurn {
            provider_id: self.info().provider_id.unwrap_or_default(),
            note,
            ..turn.clone()
        };
        if self.shared.vault.scrubber().scrub_json(&turn).is_some() {
            return Ok(());
        }
        let store = &self.shared.store;
        store.save_native_turn(&self.id, message_id, &turn)?;
        lock(&self.data).native.insert(message_id.to_string(), turn);
        Ok(())
    }

    /// Hands queued messages to the conversation: up to the one sent now if there is one,
    /// else all of them.
    fn deliver_queue(&self) -> Result<(), String> {
        let queued: Vec<QueuedInput> = {
            let mut data = lock(&self.data);
            let end = match data.urgent_upto.take() {
                Some(id) => data
                    .queue
                    .iter()
                    .position(|i| i.queue_id == id)
                    .map_or(data.queue.len(), |p| p + 1),
                None => data.queue.len(),
            };
            data.queue.drain(..end).collect()
        };
        for input in queued {
            self.add_input_message(Some(input.queue_id), input.text, input.origin)?;
        }
        Ok(())
    }

    /// Drops tool outputs of earlier steps when the context is close to the model window.
    fn trim_context(&self) -> Result<(), String> {
        let trimmed: Vec<Message> = {
            let mut data = lock(&self.data);
            let window = data
                .info
                .model_info
                .as_ref()
                .and_then(|m| m.context_length)
                .unwrap_or(DEFAULT_CONTEXT_WINDOW);
            if f64::from(data.info.context_tokens) <= CONTEXT_TRIM_THRESHOLD * f64::from(window) {
                return Ok(());
            }
            // Results of the latest step stay: the model has not seen them yet.
            let latest_step = data
                .messages
                .iter()
                .rposition(|m| m.role == Role::Assistant)
                .unwrap_or(0);
            data.messages[..latest_step]
                .iter_mut()
                .filter(|m| m.role == Role::Tool && !m.trimmed)
                .map(|m| {
                    m.trimmed = true;
                    m.clone()
                })
                .collect()
        };
        if trimmed.is_empty() {
            return Ok(());
        }
        for message in &trimmed {
            self.shared.store.update_message(&self.id, message)?;
        }
        self.emit(Event::ContextTrimmed {
            trimmed_results: trimmed.len() as u32,
        });
        Ok(())
    }

    /// Builds the next request and remembers it, with the key masked, for `GetLastRequest`.
    /// Returns the status note at its end too.
    fn build_request(&self, text_mode: bool) -> Result<(Provider, Value, Option<String>), String> {
        let info = self.info();
        let provider_id = info.provider_id.ok_or("No provider is selected.")?;
        let model = self.route(info.model.ok_or("No model is selected.")?);
        let (provider, has_key) = self.shared.provider(&provider_id)?;
        let (mut messages, model_info) = {
            let data = lock(&self.data);
            let mut chat = request_messages(&data, text_mode, Some((&provider_id, &model)));
            let vision = info
                .model_info
                .as_ref()
                .and_then(|m| m.supports_vision)
                .or_else(|| provider.sees_images(&model));
            if !text_mode && vision == Some(true) {
                hardware_tool::attach_images(&data.messages, &mut chat);
            }
            let model_info = match &data.routed {
                Some((_, cheap)) => cheap.clone(),
                None => info.model_info,
            };
            (chat, model_info)
        };

        let mut blocks =
            self.prompt_blocks(&PathBuf::from(&info.project_path), info.permission_mode)?;
        let allowed = self.allowed_tools();
        let mut tools: Vec<henia_provider::ToolDef> = self
            .shared
            .tools
            .defs()
            .into_iter()
            .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name)))
            .collect();
        if allowed
            .as_ref()
            .is_none_or(|a| a.iter().any(|t| t == delegate_tool::NAME))
        {
            tools.push(self.delegate_def());
        }
        if allowed
            .as_ref()
            .is_none_or(|a| a.iter().any(|t| t == delegate_tool::SCHEDULE))
        {
            tools.push(self.schedule_def());
        }
        if allowed
            .as_ref()
            .is_none_or(|a| a.iter().any(|t| t == crate::generate::NAME))
        {
            tools.push(crate::generate::def());
        }
        for (name, def) in [
            (
                crate::merge_queue::NAME,
                crate::merge_queue::tool_def as fn() -> _,
            ),
            (crate::budget::NAME, crate::budget::tool_def),
            (children_tool::NAME, children_tool::definition),
        ] {
            if allowed.as_ref().is_none_or(|a| a.iter().any(|t| t == name)) {
                tools.push(def());
            }
        }
        if crate::computer::status(&self.shared.store).enabled
            && allowed
                .as_ref()
                .is_none_or(|a| a.iter().any(|t| t == crate::computer::NAME))
        {
            tools.push(crate::computer::def());
        }
        // The browser, the app and hardware only once the session uses them (or the app
        // it builds is open): most sessions never call them, and their definitions are big.
        let mut groups = tool_groups::active(&lock(&self.data));
        if self.shared.eyes.owner().as_deref() == Some(self.id.as_str()) && !groups.contains(&"app")
        {
            groups.push("app");
        }
        // Browser tools only where Chrome, Edge or a downloaded Chromium is there.
        let browser = crate::browser::find(&self.shared.data_dir).is_some();
        let mut off = false;
        for (group, defs) in [
            (
                "browser",
                browser_tool::defs as fn() -> Vec<henia_provider::ToolDef>,
            ),
            ("app", eyes_tool::defs),
            ("hardware", hardware_tool::defs),
        ] {
            if group == "browser" && !browser {
                continue;
            }
            if !groups.contains(&group) {
                off = true;
                continue;
            }
            tools.extend(
                defs()
                    .into_iter()
                    .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
            );
        }
        tools.extend(
            promises_side::defs()
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        tools.extend(
            quality_side::defs()
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        tools.extend(
            hygiene_side::defs()
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        if off && allowed.is_none() {
            tools.push(tool_groups::def());
        }
        // Discovery is on demand, not a scan of every CLI/plugin before every model step.
        tools.extend(
            [crate::skills::search_def(), crate::skills::load_def()]
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        // Sorted: the servers are kept in a map, and a tool list in another order each
        // time would defeat the provider's prompt cache.
        let mut mcp_tools = self.shared.mcp.tool_defs();
        mcp_tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools.extend(
            mcp_tools
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        tools.extend(
            crate::web::defs(&self.shared)
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        tools.extend(
            [vault::list_def(), crate::wait::def()]
                .into_iter()
                .filter(|def| allowed.as_ref().is_none_or(|a| a.contains(&def.name))),
        );
        if lock(&self.data).info.kind != SessionKind::Subagent
            && allowed
                .as_ref()
                .is_none_or(|a| a.iter().any(|t| t == ask_side::NAME))
        {
            tools.push(crate::questions::def());
        }
        // Text mode: the tools are a block of the system message instead of a field.
        let tools_block =
            (text_mode && !tools.is_empty()).then(|| text_tools::prompt_block(&tools));
        if let Some(block) = &tools_block {
            blocks.push(block.clone());
            tools.clear();
        }
        lock(&self.data).tools_block = tools_block;
        let system = prompt::join(&blocks);
        let system_sha256 = prompt::sha256_hex(&system);
        messages.insert(0, ChatMessage::System(system));
        // Last: it changes now and then, and everything before it stays cached.
        let note = self.budget_note();
        messages.extend(note.clone().map(ChatMessage::Note));
        let url = provider.chat_url(&model);
        let body = provider.chat_body(&ChatRequest {
            model,
            messages,
            tools,
            info: model_info,
        });

        let mut headers = vec![("Content-Type".to_string(), "application/json".to_string())];
        if has_key {
            let (name, scheme) = provider.key_header();
            headers.push((name.to_string(), format!("{scheme}********")));
        }
        let raw = RawRequest {
            url,
            headers,
            body: serde_json::to_string_pretty(&body).unwrap_or_default(),
        };
        let mut data = lock(&self.data);
        data.last_request = Some(raw);
        data.last_system_sha256 = Some(system_sha256);
        Ok((provider, body, note))
    }

    fn count_usage(&self, reported: Option<Usage>, total: &mut Usage) {
        if let Some(usage) = reported {
            total.prompt_tokens = total.prompt_tokens.saturating_add(usage.prompt_tokens);
            total.completion_tokens = total
                .completion_tokens
                .saturating_add(usage.completion_tokens);
            total.reasoning_tokens = total
                .reasoning_tokens
                .saturating_add(usage.reasoning_tokens);
        }
        let context_tokens = match reported {
            Some(usage) => usage.prompt_tokens.saturating_add(usage.completion_tokens),
            // No usage from the provider: estimate from the conversation itself.
            None => {
                let data = lock(&self.data);
                let text: String = request_messages(&data, false, None)
                    .iter()
                    .map(message_text)
                    .collect();
                prompt::estimate_tokens(&text)
            }
        };
        self.update_info(|info| info.context_tokens = context_tokens);
    }

    /// Counts one model request: tokens, cost, and the provider's balance and limits.
    fn record_request(&self, completion: &henia_provider::Completion) {
        let info = self.info();
        let usage = completion.usage.unwrap_or_default();
        let routed = lock(&self.data).routed.clone();
        let (cost_usd, cost_source, cache_saved_usd) = crate::usage::cost_with_cache(
            completion.cost_usd,
            match &routed {
                Some((_, cheap)) => cheap.as_ref(),
                None => info.model_info.as_ref(),
            },
            usage.prompt_tokens,
            completion.cached_tokens,
            completion.cache_write_tokens,
            usage.completion_tokens,
        );
        let routed_saved_usd = routed.as_ref().and_then(|_| {
            let strong = crate::usage::cost_with_cache(
                None,
                info.model_info.as_ref(),
                usage.prompt_tokens,
                completion.cached_tokens,
                completion.cache_write_tokens,
                usage.completion_tokens,
            )
            .0?;
            Some(strong - cost_usd?)
        });
        {
            let mut data = lock(&self.data);
            data.turn_costs.push(cost_usd);
            data.stats.tokens_in += u64::from(usage.prompt_tokens);
            data.stats.tokens_out += u64::from(usage.completion_tokens);
        }
        let provider_id = info.provider_id.clone().unwrap_or_default();
        // Read apart: two locks of `data` in one statement would wait for each other.
        let (schedule_id, purpose) = {
            let data = lock(&self.data);
            (
                data.schedule_id.clone(),
                data.service_purpose.map(str::to_string),
            )
        };
        self.shared.record_usage(UsageRecord {
            at: now_ms(),
            session_id: self.id.clone(),
            engine: format!("provider:{provider_id}"),
            model: routed
                .map(|(model, _)| model)
                .or_else(|| info.model.clone()),
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            cached_tokens: completion.cached_tokens,
            cost_usd,
            cost_source,
            schedule_id,
            purpose,
            cache_write_tokens: completion.cache_write_tokens,
            cache_saved_usd,
            routed_saved_usd,
            conversation: None,
            conversation_usd: None,
        });
        if let Some(limits) = completion.limits.clone() {
            self.shared.record_limits(&self.id, &provider_id, limits);
        }
    }

    /// Runs the calls of one assistant message and stores a result for every one of them.
    /// Reads that need no question run together, everything else runs one by one in order.
    async fn run_tools(
        self: &Arc<Self>,
        message_id: &str,
        calls: &[ToolCall],
        cancel: &CancellationToken,
    ) -> Result<(), String> {
        for call in calls {
            self.emit(Event::ToolCallStarted {
                message_id: message_id.to_string(),
                call_id: call.id.clone(),
                name: call.name.clone(),
                arguments: call.arguments.clone(),
                title: None,
                kind: self
                    .shared
                    .tools
                    .get(&call.name)
                    .map(|tool| match tool.kind() {
                        ToolKind::Read => ToolCallKind::Read,
                        ToolKind::Edit => ToolCallKind::Edit,
                        ToolKind::Command => ToolCallKind::Execute,
                        ToolKind::Internal => ToolCallKind::Other,
                    }),
            });
        }
        let mut next = 0;
        while next < calls.len() {
            let mut end = next + 1;
            if self.is_free_read(&calls[next]) {
                while end < calls.len() && self.is_free_read(&calls[end]) {
                    end += 1;
                }
            }
            // A message sent now: the calls not started yet are skipped, each with a result.
            if self.urgent_pending() {
                for call in &calls[next..] {
                    let result = ToolResult::Text {
                        text: "Skipped: the user sent a new message before this call ran.".into(),
                    };
                    self.emit(Event::ToolCallFinished {
                        call_id: call.id.clone(),
                        result: result.clone(),
                        is_error: true,
                    });
                    self.append(Message {
                        role: Role::Tool,
                        tool_call_id: Some(call.id.clone()),
                        tool_result: Some(result),
                        is_error: true,
                        ..blank_message(new_id())
                    })?;
                }
                break;
            }
            let batch = &calls[next..end];
            let results = join_all(batch.iter().map(|call| self.run_tool(call, cancel))).await;
            for (call, (result, is_error)) in batch.iter().zip(results) {
                let result = self.scrub_result(result);
                let result = if !is_error
                    && matches!(
                        &result,
                        ToolResult::Command { .. } | ToolResult::Text { .. }
                    ) {
                    let raw = serde_json::to_value(&result).unwrap_or_default();
                    crate::agent_media::result(
                        Path::new(&self.info().project_path),
                        &self.shared.data_dir,
                        &self.id,
                        &[],
                        &raw,
                        None,
                        tool_result_text(&result),
                    )
                    .unwrap_or(result)
                } else {
                    result
                };
                let kind = self.tool_kind(&call.name);
                lock(&self.data).stats.tool(kind, is_error);
                self.emit(Event::ToolCallFinished {
                    call_id: call.id.clone(),
                    result: result.clone(),
                    is_error,
                });
                self.append(Message {
                    role: Role::Tool,
                    tool_call_id: Some(call.id.clone()),
                    tool_result: Some(result),
                    is_error,
                    ..blank_message(new_id())
                })?;
            }
            next = end;
        }
        Ok(())
    }

    /// A read that the current mode allows without asking.
    fn is_free_read(&self, call: &ToolCall) -> bool {
        let Some(tool) = self.shared.tools.get(&call.name) else {
            return false;
        };
        let Ok(args) = parse_arguments(&call.arguments) else {
            return false;
        };
        // A use of a secret may ask the user, and questions come one at a time.
        if !vault::references(&call.arguments).is_empty() {
            return false;
        }
        tool.kind() == ToolKind::Read && self.verdict(tool, &args).0 == Verdict::Allow
    }

    /// The permission verdict for a call, with the command and path it concerns.
    fn verdict(&self, tool: &dyn Tool, args: &Value) -> (Verdict, Option<String>, Option<String>) {
        let (mode, project) = {
            let data = lock(&self.data);
            (data.info.permission_mode, data.info.project_path.clone())
        };
        let kind = tool.kind();
        let argument = |name: &str| args.get(name).and_then(Value::as_str).map(str::to_string);
        let command = (kind == ToolKind::Command)
            .then(|| argument("command"))
            .flatten();
        let path = matches!(kind, ToolKind::Read | ToolKind::Edit)
            .then(|| argument("path"))
            .flatten();
        let inside = path
            .as_ref()
            .is_none_or(|path| allowed_area(&project, &self.roots(), path, kind));
        let rules = self.shared.store.rules(&project).unwrap_or_default();
        let verdict = permissions::check(mode, kind, inside, command.as_deref(), &rules);
        (verdict, command, path)
    }

    async fn run_tool(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        if let Some(allowed) = self.allowed_tools() {
            if !allowed.contains(&call.name) {
                return failed(format!(
                    "`{}` is not available to this subagent.",
                    call.name
                ));
            }
        }
        let secrets = match self.secret_gate(call).await {
            Ok(secrets) => secrets,
            Err(refusal) => return failed(refusal),
        };
        if call.name == vault::LIST {
            return self.run_list_secrets();
        }
        if call.name == wait_side::NAME {
            return self.run_wait(call, cancel).await;
        }
        if call.name == ask_side::NAME {
            return self.run_ask_owner(call, cancel).await;
        }
        if call.name == delegate_tool::NAME {
            return self.run_delegate(call, cancel).await;
        }
        if call.name == children_tool::NAME {
            return self.run_children(call, cancel).await;
        }
        if call.name == crate::skills::LOAD_SKILL || call.name == crate::skills::SEARCH_SKILLS {
            let name = parse_arguments(&call.arguments)
                .ok()
                .and_then(|a| {
                    a[if call.name == crate::skills::SEARCH_SKILLS {
                        "query"
                    } else {
                        "name"
                    }]
                    .as_str()
                    .map(str::to_string)
                })
                .unwrap_or_default();
            let project = PathBuf::from(self.info().project_path);
            let skills =
                crate::skills::list(&self.shared.data_dir, Some(&project), &self.shared.store);
            if call.name == crate::skills::SEARCH_SKILLS {
                return (
                    ToolResult::Text {
                        text: crate::skills::search(&skills, &name),
                    },
                    false,
                );
            }
            return match crate::skills::load(&skills, &name) {
                Ok(text) => (ToolResult::Text { text }, false),
                Err(text) => failed(text),
            };
        }
        if call.name.starts_with("mcp__") {
            return self.run_mcp(call, &secrets, cancel).await;
        }
        if call.name == crate::generate::NAME {
            return self.run_generate(call, cancel).await;
        }
        if call.name == crate::computer::NAME {
            return tokio::select! {
                result = self.run_computer(call) => result,
                _ = cancel.cancelled() => failed(STOPPED.into()),
            };
        }
        if call.name == tool_groups::NAME {
            return match tool_groups::run(&call.arguments) {
                Ok(text) => (ToolResult::Text { text }, false),
                Err(text) => failed(text),
            };
        }
        if browser_tool::NAMES.contains(&call.name.as_str()) {
            return tokio::select! {
                result = self.run_browser(call) => result,
                _ = cancel.cancelled() => failed(STOPPED.into()),
            };
        }
        if eyes_tool::NAMES.contains(&call.name.as_str()) {
            return tokio::select! {
                result = self.run_eyes(call) => result,
                _ = cancel.cancelled() => failed(STOPPED.into()),
            };
        }
        if hardware_tool::NAMES.contains(&call.name.as_str()) {
            return self.run_hardware(call, cancel).await;
        }
        if quality_side::NAMES.contains(&call.name.as_str()) {
            return tokio::select! {
                result = self.run_quality(call) => result,
                _ = cancel.cancelled() => failed(STOPPED.into()),
            };
        }
        if hygiene_side::NAMES.contains(&call.name.as_str()) {
            return self.run_hygiene(call, cancel).await;
        }
        if promises_side::NAMES.contains(&call.name.as_str()) {
            return self.run_promises(call, cancel).await;
        }
        if call.name == delegate_tool::SCHEDULE {
            return self.run_schedule(call).await;
        }
        if call.name == crate::merge_queue::NAME {
            let mode = self.info().permission_mode;
            if mode == PermissionMode::Plan {
                return failed("The session is in plan mode (read only).".into());
            }
            // Merging lands commits and runs the project's commands: the user agrees to
            // every action but reading the queue, unless the session has full access.
            let what = match crate::merge_queue::call_text(&self.shared, &call.arguments) {
                Ok(what) => what,
                Err(refusal) => return failed(refusal),
            };
            if let Some(what) = what {
                if mode != PermissionMode::FullAccess {
                    match self
                        .ask_once(
                            PermissionKind::Command,
                            crate::merge_queue::NAME,
                            call.id.clone(),
                            &what,
                            cancel,
                        )
                        .await
                    {
                        Ok(true) => {}
                        Ok(false) => {
                            return failed("The user did not allow this merge queue action.".into())
                        }
                        Err(error) => return failed(error),
                    }
                }
            }
            return match crate::merge_queue::run_tool(&self.shared, &self.id, &call.arguments).await
            {
                Ok(text) => (ToolResult::Text { text }, false),
                Err(text) => failed(text),
            };
        }
        if call.name == crate::budget::NAME {
            return match crate::budget::session_report(&self.shared, self) {
                Ok(report) => (
                    ToolResult::Text {
                        text: crate::budget::tool_text(&report, self.shared.clock.now_ms()),
                    },
                    false,
                ),
                Err(text) => failed(text),
            };
        }
        if call.name == crate::web::FETCH || call.name == crate::web::SEARCH {
            return self.run_web(call, &secrets, cancel).await;
        }
        if call.name == text_tools::INVALID {
            return failed(text_tools::invalid_result(&call.arguments));
        }
        let Some(tool) = self.shared.tools.get(&call.name) else {
            return failed(format!(
                "There is no tool named `{}`. Available tools: {}.",
                call.name,
                self.shared.tools.names().join(", ")
            ));
        };
        let mut args = match parse_arguments(&call.arguments) {
            Ok(args) => args,
            Err(error) => {
                return failed(format!(
                    "The arguments are not valid JSON ({error}). Call the tool again with a complete JSON object."
                ))
            }
        };
        if cancel.is_cancelled() {
            return failed(STOPPED.into());
        }
        let note = match self.authorize(tool, call, &mut args, cancel).await {
            Ok(note) => note,
            Err(refusal) => return failed(refusal),
        };
        if let Err(refusal) = self.hooks_before(tool, call, &args, cancel).await {
            return failed(refusal);
        }
        let path = args.get("path").and_then(Value::as_str).map(str::to_string);
        let lines = self.scope_lines(tool, &args);
        let edited = (tool.kind() == ToolKind::Edit)
            .then(|| path.clone())
            .flatten();
        if let Some(path) = &edited {
            if let Err(conflict) = self.claim(path) {
                return failed(conflict);
            }
            self.checkpoint_before(path, None);
        }
        // Read before the values of secrets go in.
        let watch = self.evidence_call(tool, &args).await;
        let env = self.reveal_args(tool.name(), &mut args, &secrets);
        // Before the literal, which keeps the session's data locked to its end.
        let sandbox = self.sandbox();
        let ctx = ToolCtx {
            root: PathBuf::from(&lock(&self.data).info.project_path),
            call_id: call.id.clone(),
            cancel: cancel.clone(),
            env,
            scrub: vault_side::scrubber(self),
            session_id: self.id.clone(),
            sandbox,
            emit: {
                let session = self.clone();
                Arc::new(move |event| session.emit(event))
            },
        };
        let outcome = match tool.call(&ctx, args).await {
            Ok(ToolResult::Command {
                output,
                exit_code,
                timed_out,
                truncated,
            }) => {
                let output = note
                    .map(|note| format!("{note}\n{output}"))
                    .unwrap_or(output);
                let result = ToolResult::Command {
                    output,
                    exit_code,
                    timed_out,
                    truncated,
                };
                (result, false)
            }
            Ok(result) => (result, false),
            Err(error) => failed(error),
        };
        let (result, is_error) = outcome;
        if let Some(watch) = watch {
            self.evidence_called(watch, &result).await;
        }
        // Hooks after the tool see the result as the model will.
        let mut result = self.scrub_result(result);
        if !is_error {
            self.after_tool(tool, path, lines, &mut result, cancel)
                .await;
        }
        // After the hooks: a formatter run on the edited file is the agent's change too.
        if let Some(path) = &edited {
            self.checkpoint_after(path);
            self.note_edit(path);
            // Another working session claimed the file on the board: the agent hears of it.
            if let Some(note) = self.board_note(path) {
                match &mut result {
                    ToolResult::Text { text } | ToolResult::File { text, .. } => {
                        text.push_str(&format!("\n\n{note}"));
                    }
                    ToolResult::Diff { diff, .. } => diff.push_str(&format!("\n\n{note}")),
                    _ => {}
                }
            }
        }
        (result, is_error)
    }

    /// Checks permissions for a call, asking the user when needed. `Ok` carries a note for the
    /// model when the user changed the command, `Err` the reason the call does not run.
    async fn authorize(
        &self,
        tool: &dyn Tool,
        call: &ToolCall,
        args: &mut Value,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, String> {
        // The user just allowed this very edit past the scope: an ordinary question about
        // the same edit inside the project would ask twice. Anything else is still checked.
        let scope_allowed = self.scope_gate(tool, call, args, cancel).await?;
        let (verdict, command, path) = self.verdict(tool, args);
        let mode = lock(&self.data).info.permission_mode;
        let project = lock(&self.data).info.project_path.clone();
        // What a deletion would take: shown on the card, and where no card is shown, a
        // command that would reach through a link does not run.
        let removal = match command.clone().filter(|_| tool.kind() == ToolKind::Command) {
            Some(line) => {
                let folder = PathBuf::from(&project);
                tokio::task::spawn_blocking(move || crate::removal::rehearse(&line, &folder))
                    .await
                    .map_err(|e| e.to_string())?
            }
            None => None,
        };
        let refusal = removal.as_ref().and_then(crate::removal::refusal);
        let unasked = || refusal.clone().map_or(Ok(None), Err);
        let ordinary_edit = verdict == Verdict::Ask(PermissionKind::Edit)
            && path
                .as_ref()
                .is_some_and(|path| allowed_area(&project, &self.roots(), path, tool.kind()));
        if scope_allowed && ordinary_edit {
            return Ok(None);
        }
        let kind = match verdict {
            _ if mode == PermissionMode::Auto && tool.kind() != ToolKind::Internal => {
                if self
                    .auto_allows(
                        tool.kind(),
                        call,
                        command.as_deref(),
                        path.as_deref(),
                        cancel,
                    )
                    .await?
                {
                    return unasked();
                }
                match tool.kind() {
                    ToolKind::Read => PermissionKind::ReadOutside,
                    ToolKind::Edit => PermissionKind::Edit,
                    _ => PermissionKind::Command,
                }
            }
            Verdict::Allow => return unasked(),
            Verdict::Deny(reason) => return Err(reason),
            Verdict::Ask(kind) => kind,
        };
        let project = lock(&self.data).info.project_path.clone();
        let inside = path
            .as_ref()
            .is_none_or(|path| allowed_area(&project, &self.roots(), path, tool.kind()));
        let request = PermissionRequest {
            request_id: new_id(),
            call_id: call.id.clone(),
            tool: call.name.clone(),
            kind,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: match kind {
                PermissionKind::Command => command.is_some(),
                PermissionKind::Edit => inside,
                PermissionKind::ReadOutside
                | PermissionKind::Tool
                | PermissionKind::Site
                | PermissionKind::Internet
                | PermissionKind::Scope
                | PermissionKind::Secret
                | PermissionKind::Budget
                | PermissionKind::Hardware
                | PermissionKind::Promise => false,
            },
            command: command.clone(),
            path,
            title: None,
            scope: None,
            secret: None,
            removal,
        };
        // One question at a time: the answer slot is shared with an external agent's.
        let _one_at_a_time = tokio::select! {
            turn = self.ask_lock.lock() => turn,
            _ = cancel.cancelled() => return Err(STOPPED.into()),
        };
        let (answer, answered) = oneshot::channel();
        lock(&self.data).pending = Some((request.clone(), answer));
        self.set_state(SessionState::WaitingForUser, None);
        self.emit(Event::PermissionRequested {
            request: request.clone(),
        });
        let decision = tokio::select! {
            decision = answered => decision.ok(),
            _ = cancel.cancelled() => None,
        };
        lock(&self.data).pending = None;
        self.set_state(SessionState::Running, None);

        match decision {
            None => Err(STOPPED.into()),
            Some(PermissionDecision::Deny) => Err("The user did not allow this action.".into()),
            Some(PermissionDecision::AllowOnce) => Ok(None),
            Some(PermissionDecision::AllowAlways { prefix }) => {
                match (kind, &command) {
                    (PermissionKind::Command, Some(command)) => {
                        let prefix = prefix
                            .filter(|p| !p.trim().is_empty())
                            .unwrap_or_else(|| permissions::default_prefix(command));
                        let project = lock(&self.data).info.project_path.clone();
                        self.shared.store.add_rule(&project, prefix.trim())?;
                    }
                    (PermissionKind::Edit, _) if request.can_always => {
                        // A child cannot widen its mode beyond its parent's; it simply asks again.
                        let _ = self.set_permission_mode(PermissionMode::AcceptEdits);
                    }
                    _ => {}
                }
                Ok(None)
            }
            Some(PermissionDecision::Modify { command }) => {
                if kind != PermissionKind::Command {
                    return Ok(None);
                }
                let note = format!("[The user changed the command to: {command}]");
                args["command"] = json!(command);
                Ok(Some(note))
            }
        }
    }
}

impl Session {
    /// How tool calls go to the session's model.
    fn tool_mode(&self) -> ToolCallMode {
        let info = self.info();
        text_tools::mode_for(
            &text_tools::modes(&self.shared.store),
            info.provider_id.as_deref().unwrap_or_default(),
            info.model.as_deref().unwrap_or_default(),
        )
    }

    /// Whether the next request describes the tools as text.
    fn text_mode(&self) -> bool {
        match self.tool_mode() {
            ToolCallMode::Native => false,
            ToolCallMode::Text => true,
            ToolCallMode::Auto => {
                let data = lock(&self.data);
                data.text_tools
                    || data.info.model_info.as_ref().and_then(|m| m.supports_tools) == Some(false)
            }
        }
    }

    /// `generate_image`: into the session's data folder, or into a project folder when the
    /// user allows that edit.
    async fn run_generate(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        let mut args = match parse_arguments(&call.arguments) {
            Ok(args) => args,
            Err(error) => return failed(format!("The arguments are not valid JSON ({error}).")),
        };
        let settings = crate::generate::settings(&self.shared.store);
        if settings.provider_id.is_none() || settings.model.is_none() {
            let text = crate::generate::NO_PROVIDER.to_string();
            return (ToolResult::Text { text }, false);
        }
        // A paid request that sends the prompt out: asked like an MCP tool, wherever the
        // images go.
        let info = self.info();
        let rule = format!("tool:{}", crate::generate::NAME);
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        let allowed = match info.permission_mode {
            PermissionMode::FullAccess => true,
            PermissionMode::Plan => {
                return failed("The session is in plan mode (read only).".into())
            }
            _ if rules.iter().any(|r| r.trim() == rule) => true,
            _ => {
                let prompt = args["prompt"].as_str().unwrap_or_default();
                let count = prompt.chars().count();
                let shown = if count > 2000 {
                    let start: String = prompt.chars().take(2000).collect();
                    format!("{start}... ({count} characters in all)")
                } else {
                    prompt.to_string()
                };
                let request = PermissionRequest {
                    request_id: new_id(),
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    kind: PermissionKind::Tool,
                    command: Some(format!("{} {shown}", call.name)),
                    path: None,
                    paths: Vec::new(),
                    paths_incomplete: false,
                    can_always: true,
                    title: Some("Generate images with the generation model".into()),
                    scope: None,
                    secret: None,
                    removal: None,
                };
                match self.ask_user(request).await {
                    Some(PermissionDecision::AllowOnce) => true,
                    Some(PermissionDecision::AllowAlways { .. }) => {
                        let _ = self.shared.store.add_rule(&info.project_path, &rule);
                        true
                    }
                    _ => false,
                }
            }
        };
        if !allowed {
            return failed("The user did not allow this action.".into());
        }
        let folder = match args["folder"].as_str().map(str::to_string) {
            Some(folder) => {
                let (resolved, inside) = tools::resolve(Path::new(&info.project_path), &folder);
                if !inside {
                    return failed("The folder must be inside the project.".into());
                }
                args["path"] = json!(folder);
                if let Err(refusal) = self
                    .authorize(&crate::generate::SaveImages, call, &mut args, cancel)
                    .await
                {
                    return failed(refusal);
                }
                resolved
            }
            None => self.shared.data_dir.join("images").join(&self.id),
        };
        let generated = tokio::select! {
            generated = crate::generate::generate(&self.shared, &self.id, &args, &folder) => generated,
            _ = cancel.cancelled() => return failed(STOPPED.into()),
        };
        match generated {
            Ok(result) => {
                self.shared.telemetry.record(telemetry::Event::Feature {
                    name: telemetry::Feature::ImageGeneration,
                });
                (result, false)
            }
            Err(error) => failed(error),
        }
    }

    /// The `auto` mode's decision for a call: rules first, the judge for unclear cases.
    /// Every decision goes into the session's history with its reason.
    async fn auto_allows(
        &self,
        kind: ToolKind,
        call: &ToolCall,
        command: Option<&str>,
        path: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<bool, String> {
        let (project, request) = {
            let data = lock(&self.data);
            let request = data
                .messages
                .iter()
                .rev()
                .find(|m| m.role == Role::User)
                .map(|m| crate::pull_request::own_words(&m.text).to_string())
                .unwrap_or_default();
            (data.info.project_path.clone(), request)
        };
        let inside = path.is_none_or(|path| allowed_area(&project, &self.roots(), path, kind));
        let rules = self.shared.store.rules(&project).unwrap_or_default();
        let class = crate::auto::classify(kind, inside, command, Path::new(&project), &rules);
        let (allowed, decided_by, reason) = match class {
            crate::auto::Class::Safe(reason) => (true, AutoDecider::Rules, reason),
            crate::auto::Class::Risky(reason) => (false, AutoDecider::Rules, reason),
            crate::auto::Class::Unclear(unclear) => {
                let action = match (command, path) {
                    (Some(command), _) => format!("run the command `{command}`"),
                    (None, Some(path)) => format!(
                        "{} `{path}` with {}",
                        if kind == ToolKind::Edit {
                            "change"
                        } else {
                            "read"
                        },
                        call.name
                    ),
                    (None, None) => format!("call {} with {}", call.name, call.arguments),
                };
                let judged = tokio::select! {
                    judged = crate::auto::judge(&self.shared, &self.id, &project, &request, &action) => judged,
                    _ = cancel.cancelled() => return Err(STOPPED.into()),
                };
                match judged {
                    Ok((allowed, reason)) => (allowed, AutoDecider::Judge, reason),
                    Err(why) => (false, AutoDecider::Rules, format!("{unclear}, and {why}")),
                }
            }
        };
        self.emit(Event::AutoDecided {
            decision: AutoDecision {
                call_id: call.id.clone(),
                tool: call.name.clone(),
                command: command.map(str::to_string),
                path: path.map(str::to_string),
                outcome: if allowed {
                    AutoOutcome::Allowed
                } else {
                    AutoOutcome::Asked
                },
                decided_by,
                reason,
            },
        });
        self.record_auto(self.tool_kind(&call.name), allowed);
        Ok(allowed)
    }
}

/// A short code for a provider error, never its message.
fn provider_code(error: &ProviderError) -> telemetry::Code {
    use telemetry::Code;
    match error {
        ProviderError::Auth => Code::http(401),
        ProviderError::NoBalance => Code::http(402),
        ProviderError::BadRequest(_) => Code::http(400),
        ProviderError::RateLimited { .. } => Code::http(429),
        ProviderError::Http { status, .. } => Code::http(*status),
        ProviderError::Api(_) => Code::of("api_error"),
        ProviderError::Network(_) => Code::of("network"),
        ProviderError::Unreachable(_) => Code::of("unreachable"),
        ProviderError::StreamInterrupted => Code::of("stream_cut"),
        #[allow(unreachable_patterns)]
        _ => Code::of("other"),
    }
}

/// Whether the path counts as inside the project for permissions. Edits under `.git`
/// never do, since they can make git run code.
fn allowed_area(project: &str, extra: &[PathBuf], path: &str, kind: ToolKind) -> bool {
    let root = PathBuf::from(project);
    let (resolved, inside) = tools::resolve_within(&root, extra, path);
    // `.git` is off limits in every root, the extra ones too.
    let sensitive = std::iter::once(root.as_path())
        .chain(extra.iter().map(PathBuf::as_path))
        .any(|r| tools::is_sensitive(r, &resolved));
    inside && !(kind == ToolKind::Edit && sensitive)
}

fn blank_message(id: String) -> Message {
    Message {
        origin: None,
        id,
        role: Role::Assistant,
        text: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        tool_result: None,
        is_error: false,
        trimmed: false,
    }
}

/// Models may send no arguments at all for tools without required ones.
fn parse_arguments(arguments: &str) -> Result<Value, serde_json::Error> {
    if arguments.trim().is_empty() {
        return Ok(json!({}));
    }
    serde_json::from_str(arguments)
}

/// What the model reads as the result of a tool call.
pub fn result_text(message: &Message) -> String {
    if message.trimmed {
        return TRIMMED_PLACEHOLDER.to_string();
    }
    let text = message
        .tool_result
        .as_ref()
        .map(tool_result_text)
        .unwrap_or_default();
    if message.is_error {
        format!("Error: {text}")
    } else {
        text
    }
}

/// A tool's result as the model reads it.
pub fn tool_result_text(result: &ToolResult) -> String {
    match result {
        ToolResult::Text { text } => text.clone(),
        ToolResult::Videos { text, videos, .. } => format!(
            "{}\n{}",
            text,
            videos
                .iter()
                .map(|v| v.path.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        ),
        ToolResult::Diff { path, diff } => format!(
            "Updated {path}
{diff}"
        ),
        ToolResult::File { text, .. } => text.clone(),
        ToolResult::Command {
            output,
            exit_code,
            timed_out,
            ..
        } => {
            let status = match (exit_code, timed_out) {
                (Some(code), _) => format!("[exit code: {code}]"),
                (None, true) => "[timed out, the process was killed]".to_string(),
                (None, false) => "[stopped by the user, the process was killed]".to_string(),
            };
            format!(
                "{output}
{status}"
            )
        }
        ToolResult::Images { images, .. } => {
            let mut text = format!("{} image(s) saved:", images.len());
            for image in images {
                text.push_str(&format!(
                    "
- {} ({}x{} {}, {})",
                    image.path, image.width, image.height, image.format, image.model
                ));
            }
            text
        }
        ToolResult::Browser {
            url,
            title,
            frame_path,
            width,
            height,
            click,
            text,
        } => {
            let mut out = format!(
                "Page: {title}
{url}"
            );
            if let Some(point) = click {
                out.push_str(&format!(
                    "
Clicked at {:.0},{:.0}.",
                    point.x, point.y
                ));
            }
            if let Some(path) = frame_path {
                out.push_str(&format!(
                    "
A frame of the page ({width}x{height}) is at {path}."
                ));
            }
            if let Some(text) = text {
                out.push_str(&format!(
                    "

{text}"
                ));
            }
            out
        }
        result @ (ToolResult::AppView { .. } | ToolResult::UiCheck { .. }) => {
            crate::app_eyes::model_text(result)
        }
        result @ (ToolResult::Serial { .. }
        | ToolResult::Capture { .. }
        | ToolResult::Mqtt { .. }
        | ToolResult::Simulator { .. }) => hardware_tool::model_text(result),
        result @ ToolResult::Visual { .. } => crate::visual::model_text(result),
        result @ ToolResult::AppLogs { .. } => crate::app_logs::model_text(result),
    }
}

/// Converts stored messages to the wire shape. Every tool call gets an answer, even if
/// the core went down before its result was stored.
fn chat_messages(messages: &[Message]) -> Vec<ChatMessage> {
    chat_messages_with(messages, |_| None)
}

/// `native` gives the answer as the provider sent it, for a message it is to be used for.
fn chat_messages_with<'a>(
    messages: &[Message],
    native: impl Fn(&str) -> Option<&'a NativeTurn>,
) -> Vec<ChatMessage> {
    fn close(unanswered: &mut Vec<String>, chat: &mut Vec<ChatMessage>) {
        for call_id in unanswered.drain(..) {
            chat.push(ChatMessage::Tool {
                call_id,
                text: "Error: the call was interrupted before it produced a result.".into(),
            });
        }
    }
    let mut chat = Vec::with_capacity(messages.len());
    let mut unanswered: Vec<String> = Vec::new();
    for message in messages {
        match message.role {
            Role::Tool => {
                let call_id = message.tool_call_id.clone().unwrap_or_default();
                unanswered.retain(|id| *id != call_id);
                chat.push(ChatMessage::Tool {
                    call_id,
                    text: result_text(message),
                });
            }
            Role::User => {
                close(&mut unanswered, &mut chat);
                chat.push(ChatMessage::User(message.text.clone()));
            }
            Role::Assistant => {
                close(&mut unanswered, &mut chat);
                unanswered = message
                    .tool_calls
                    .iter()
                    .map(|call| call.id.clone())
                    .collect();
                let turn = native(&message.id).cloned();
                // The note the answer was given to stays before it: a request the provider
                // signed is only ever added to.
                let note = turn.as_ref().and_then(|t| t.note.clone());
                chat.extend(note.map(ChatMessage::Note));
                chat.push(ChatMessage::Assistant {
                    text: message.text.clone(),
                    tool_calls: message.tool_calls.clone(),
                    native: turn,
                });
            }
        }
    }
    close(&mut unanswered, &mut chat);
    chat
}

/// The history as the next request sends it: the summary in place of what it covers, and
/// in text mode calls and results written as text. `target` is the connection and the model
/// the request is for: only their own answers go back in the provider's form.
fn request_messages(
    data: &Data,
    text_mode: bool,
    target: Option<(&str, &str)>,
) -> Vec<ChatMessage> {
    let (head, tail) = compact::visible(&data.messages, data.compaction.as_ref());
    let mut chat = if text_mode {
        text_tools::history(tail, result_text)
    } else {
        chat_messages_with(tail, |id| {
            data.native
                .get(id)
                .filter(|turn| target == Some((&turn.provider_id, &turn.model)))
        })
    };
    if let Some(head) = head {
        chat.insert(0, head);
    }
    chat
}

fn message_text(message: &ChatMessage) -> String {
    match message {
        ChatMessage::System(text)
        | ChatMessage::User(text)
        | ChatMessage::Note(text)
        | ChatMessage::Tool { text, .. }
        | ChatMessage::UserImages { text, .. } => text.clone(),
        ChatMessage::Assistant {
            text, tool_calls, ..
        } => {
            let arguments: String = tool_calls
                .iter()
                .map(|call| call.arguments.as_str())
                .collect();
            format!("{text}{arguments}")
        }
    }
}

/// A provider error that says the provider cannot serve now: a key that is refused, a
/// server error, a broken connection. A bad request is the task's own problem.
pub(crate) fn provider_unavailable(error: &ProviderError) -> bool {
    match error {
        ProviderError::Auth | ProviderError::Network(_) | ProviderError::Unreachable(_) => true,
        ProviderError::Http { status, .. } => *status == 403 || *status >= 500,
        ProviderError::StreamInterrupted => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unanswered_calls_get_a_placeholder_result() {
        let call = |id: &str| ToolCall {
            id: id.into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        };
        let messages = vec![
            Message {
                role: Role::User,
                text: "go".into(),
                ..blank_message("1".into())
            },
            Message {
                tool_calls: vec![call("a"), call("b")],
                ..blank_message("2".into())
            },
            Message {
                role: Role::Tool,
                tool_call_id: Some("a".into()),
                tool_result: Some(ToolResult::Text {
                    text: "data".into(),
                }),
                trimmed: true,
                ..blank_message("3".into())
            },
            Message {
                role: Role::User,
                text: "next".into(),
                ..blank_message("4".into())
            },
        ];
        let chat = chat_messages(&messages);
        assert_eq!(chat.len(), 5);
        assert_eq!(
            chat[2],
            ChatMessage::Tool {
                call_id: "a".into(),
                text: TRIMMED_PLACEHOLDER.into()
            }
        );
        assert!(
            matches!(&chat[3], ChatMessage::Tool { call_id, text } if call_id == "b" && text.contains("interrupted"))
        );
        assert_eq!(chat[4], ChatMessage::User("next".into()));
    }
}
