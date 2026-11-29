//! The `delegate` tool: a session hands tasks to children that run in parallel, each with
//! its own context, engine and model, and gets their final reports as the tool result.
//!
//! A subagent lives within the parent's turn and is shown inside it; a subsession stays
//! in the session list. Both are the same kind of child session.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use henia_protocol::{
    Delivery, EngineKind, Event, IsolationMode, OutputStream, PermissionDecision, PermissionKind,
    PermissionMode, PermissionRequest, Role, RunTarget, SessionKind, ToolCall, ToolResult, TurnEnd,
};
use henia_provider::ToolDef;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::Session;
use crate::app::NewSession;
use crate::delegate::{self, parse_target, target_text};
use crate::{lock, tools};

pub const NAME: &str = "delegate";
pub const SCHEDULE: &str = "schedule";

fn local_time(at: u64) -> String {
    chrono::DateTime::from_timestamp_millis(at as i64)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_default()
}
/// How long a stopped child may take to wind down.
const STOP_GRACE: Duration = Duration::from_secs(20);

#[derive(Deserialize)]
struct Task {
    task: String,
    title: Option<String>,
    target: Option<String>,
    #[serde(rename = "type")]
    agent_type: Option<String>,
}

#[derive(Deserialize)]
struct Args {
    tasks: Vec<Task>,
    mode: Option<String>,
    isolation: Option<String>,
}

impl Session {
    /// The tool definition, listing the engines, models and subagent types to choose from.
    pub(super) fn delegate_def(&self) -> ToolDef {
        let settings = delegate::settings(&self.shared.store, Some(&self.info().project_path))
            .map(|(s, _)| s)
            .unwrap_or_else(|_| delegate::default_settings());
        let mode = match settings.mode {
            henia_protocol::DelegationMode::Subsession => "subsession",
            henia_protocol::DelegationMode::Subagent => "subagent",
        };
        let types = delegate::agent_types(&self.shared.store).unwrap_or_default();
        let types: Vec<String> = types
            .iter()
            .map(|t| format!("{} ({})", t.name, t.description))
            .collect();
        let targets = self.shared.target_choices();
        ToolDef {
            name: NAME.into(),
            description: format!(
                "Hand self-contained tasks to child agents. They run in parallel, each with its own \
                 context, and you get each one's final report. The user's default mode is {mode}. mode \"subagent\" is for parts \
                 of your current task; \"subsession\" starts a session that stays in the user's session \
                 list in its own isolated project copy. Use this tool instead of the engine's built-in subagents. When the user names an engine or model for this work, pass it as `target`; \
                 otherwise leave `target` out to use the default. Targets: {}. Types: {}.",
                targets.join(", "),
                types.join("; ")
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "tasks": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "task": { "type": "string", "description": "Everything the child needs to know: it does not see this conversation" },
                                "title": { "type": "string", "description": "A few words shown to the user" },
                                "target": { "type": "string", "description": "Engine and model, one of the listed targets" },
                                "type": { "type": "string", "description": "Subagent type, `general` by default" }
                            },
                            "required": ["task"]
                        }
                    },
                    "mode": { "type": "string", "enum": ["subagent", "subsession"] },
                    "isolation": { "type": "string", "enum": ["shared", "isolated"], "description": "\"isolated\" gives each child its own copy of the project, so children changing files do not get in each other's way; the user applies a copy's changes. Leave out for the default" }
                },
                "required": ["tasks"]
            }),
        }
    }

    pub(super) async fn run_delegate(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        // A native parent awaiting this tool must not occupy the CPU admission its child needs.
        let _waiting_for_children = self.shared.pool.suspend_work(&self.id);
        let failed = |text: String| (ToolResult::Text { text }, true);
        let args: Args = match serde_json::from_str::<Value>(&call.arguments)
            .map_err(|e| e.to_string())
            .and_then(|v| serde_json::from_value(v).map_err(|e| e.to_string()))
        {
            Ok(args) => args,
            Err(error) => return failed(format!("Invalid arguments: {error}")),
        };
        if args.tasks.is_empty() {
            return failed("Give at least one task.".into());
        }
        let project = self.info().project_path;
        let (settings, _) = match delegate::settings(&self.shared.store, Some(&project)) {
            Ok(settings) => settings,
            Err(error) => return failed(error),
        };
        let kind = match args.mode.as_deref() {
            None => match settings.mode {
                henia_protocol::DelegationMode::Subsession => SessionKind::Subsession,
                henia_protocol::DelegationMode::Subagent => SessionKind::Subagent,
            },
            Some("subagent") => SessionKind::Subagent,
            Some("subsession") => SessionKind::Subsession,
            Some(other) => return failed(format!("Unknown mode `{other}`.")),
        };
        let isolated = match args.isolation.as_deref() {
            None => settings.isolation == IsolationMode::Isolated,
            Some("shared") => false,
            Some("isolated") => true,
            Some(other) => return failed(format!("Unknown isolation `{other}`.")),
        };
        let isolated = isolated || kind == SessionKind::Subsession;
        let copy_skips = settings.copy_skips.clone();
        let types = delegate::agent_types(&self.shared.store).unwrap_or_default();
        let max_concurrent = settings.max_concurrent;

        let persistent = kind == SessionKind::Subsession;
        let registration = if persistent {
            match self.register_child_batch(cancel) {
                Ok(registration) => Some(registration),
                Err(error) => return failed(error),
            }
        } else {
            None
        };
        // Subscribe before any child can prepare, start, or report.
        let events = persistent.then(|| self.shared.events.subscribe());
        let members = Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
        let batch_members = members.clone();
        let session = self.clone();
        let call = call.clone();
        let call_id = call.id.clone();
        let parent_cancel = cancel.clone();
        let cancel = registration
            .as_ref()
            .map_or_else(|| cancel.clone(), |r| r.cancel.clone());
        let batch = async move {
            let _registration = registration;
            let runs = args.tasks.into_iter().enumerate().map(|(n, task)| {
            let session = &session;
            let call = &call;
            let cancel = &cancel;
            let batch_members = &batch_members;
            let types = &types;
            let settings = &settings;
            let project = project.clone();
            let copy_skips = copy_skips.clone();
            async move {
                let title = task
                    .title
                    .clone()
                    .unwrap_or_else(|| task.task.chars().take(50).collect());
                let label = format!("{}. {title}", n + 1);
                let run = async {
                    if cancel.is_cancelled() {
                        return Err("Stopped before it started.".to_string());
                    }
                    let type_name = task.agent_type.as_deref().unwrap_or("general");
                    let agent_type = types
                        .iter()
                        .find(|t| t.name == type_name)
                        .cloned()
                        .ok_or_else(|| format!("There is no subagent type `{type_name}`."))?;
                    let target: Option<RunTarget> = match &task.target {
                        Some(text) => Some(parse_target(text)?),
                        None => agent_type.target.clone(),
                    };
                    // One lane per engine and nesting level: a parent waiting for its children
                    // never holds the slots they need. The child is made once it has a slot.
                    let lane = session.lane_of(target.as_ref(), kind, settings);
                    let max = max_concurrent;
                    let permit = tokio::select! {
                        permit = session.shared.pool.acquire(&lane, max, &title, |ahead| {
                            session.emit(Event::ToolCallOutput {
                                call_id: call.id.clone(),
                                stream: OutputStream::Stdout,
                                chunk: format!("\"{title}\" waits in the queue, {ahead} ahead
"),
                            });
                        }) => permit?,
                        _ = cancel.cancelled() => return Err("Stopped before it started.".to_string()),
                    };
                    if kind == SessionKind::Subsession && cancel.is_cancelled() {
                        return Err("Stopped before it started.".to_string());
                    }
                    let instructions = agent_type.instructions.clone();
                    // A read-only child changes nothing: it needs no copy.
                    let copy = if isolated && !agent_type.read_only {
                        Some(session.make_copy(&project, &title, copy_skips).await?)
                    } else {
                        None
                    };
                    if kind == SessionKind::Subsession && cancel.is_cancelled() {
                        if let Some(copy) = copy { crate::attempts::drop_copy(&session.shared, copy).await; }
                        return Err("Stopped before it started.".to_string());
                    }
                    let child = session
                        .shared
                        .create_session(NewSession {
                            group_id: None,
                            project_path: copy.as_ref().map_or(project, |c| c.path.clone()),
                            agent_id: None,
                            target,
                            parent: Some(session.clone()),
                            kind,
                            parent_call_id: Some(call.id.clone()),
                            agent_type: Some(agent_type),
                            workspace_id: copy.as_ref().map(|c| c.id.clone()),
                        })
                        .await;
                    let child = match (child, &copy) {
                        (Ok(child), _) => child,
                        (Err(error), Some(copy)) => {
                            crate::attempts::drop_copy(&session.shared, copy.clone()).await;
                            return Err(error);
                        }
                        (Err(error), None) => return Err(error),
                    };
                    if let Some(copy) = &copy {
                        let _ = crate::workspace::update(&session.shared.store, &copy.id, |mut w| {
                            w.session_id = Some(child.id.clone());
                            Some(w)
                        });
                    }
                    if kind == SessionKind::Subsession && cancel.is_cancelled() {
                        child.stop();
                        return Err("Stopped before it started.".to_string());
                    }
                    lock(batch_members).insert(child.id.clone());
                    let prompt = if instructions.is_empty() {
                        task.task.clone()
                    } else {
                        format!("{instructions}\n\n{}", task.task)
                    };
                    let persistent = kind == SessionKind::Subsession;
                    let child_id = child.id.clone();
                    let parent = session.clone();
                    let call_id = call.id.clone();
                    let child_cancel = if persistent { CancellationToken::new() } else { cancel.clone() };
                    let start_cancel = cancel.clone();
                    // Own the resource slot and cleanup independently of the parent's wait.
                    let mut running = tokio::spawn(async move {
                    let result = if persistent && start_cancel.is_cancelled() {
                        child.stop();
                        Err("Stopped before it started.".to_string())
                    } else if persistent {
                        match parent.admit_persistent_child(&child, &start_cancel, prompt, Some(title.clone())) {
                            Ok(events) => child.wait_child_turn(events, &child_cancel, Some((parent.as_ref(), call_id.as_str()))).await,
                            Err(error) => Err(error),
                        }
                    } else {
                        child
                        .run_to_end(
                            prompt,
                            Some(title.clone()),
                            &child_cancel,
                            Some((parent.as_ref(), call_id.as_str())),
                        )
                        .await
                    };
                    // Files the child claimed are free again.
                    lock(&parent.shared.claims).retain(|_, holder| *holder != child.id);
                    if result.is_ok() {
                        parent.shared.pool.success(&lane);
                    }
                    drop(permit);
                    let info = child.info();
                    let on = match (&info.engine.agent_name, &info.model) {
                        (Some(agent), Some(model)) => format!("{agent}, {model}"),
                        (Some(agent), None) => agent.clone(),
                        (None, Some(model)) => model.clone(),
                        (None, None) => target_text(&RunTarget::Inherit),
                    };
                    let copy_note = match &copy {
                        Some(copy) => crate::attempts::copy_report(&parent.shared, copy).await,
                        None => String::new(),
                    };
                    let report = result.map(|text| format!("{text}\n(session {}, {on}){copy_note}", child.id));
                    if persistent {
                        let text = report.as_ref().cloned().unwrap_or_else(|e| format!("Stopped or failed: {e}"));
                        let kind = if report.is_ok() { henia_protocol::BoardPostKind::Done } else { henia_protocol::BoardPostKind::Handover };
                        let _ = crate::board::post(&parent.shared, &parent.info().project_path, &crate::board::Author { session_id: child.id.clone(), title: info.title }, kind, &text, Vec::new());
                    }
                    report
                    });
                    tokio::select! {
                        result = &mut running => result.map_err(|e| format!("The child task failed: {e}"))?,
                        _ = cancel.cancelled(), if persistent => Ok(format!("Subsession {child_id} continues independently. Its report will appear on the project board.")),
                    }
                };
                match run.await {
                    Ok(text) => (format!("## {label}\n{text}"), true),
                    Err(error) => (format!("## {label}\nFailed: {error}"), false),
                }
            }
        });
            let results = join_all(runs).await;
            let all_failed = results.iter().all(|(_, ok)| !ok);
            let text: Vec<String> = results.into_iter().map(|(text, _)| text).collect();
            (
                ToolResult::Text {
                    text: text.join("\n\n"),
                },
                all_failed,
            )
        };
        if let Some(events) = events {
            // The coordinator owns every preparation future, not only started children.
            self.wait_persistent_batch(
                &call_id,
                &parent_cancel,
                members,
                tokio::spawn(batch),
                events,
            )
            .await
        } else {
            batch.await
        }
    }

    async fn wait_persistent_batch(
        &self,
        call_id: &str,
        cancel: &CancellationToken,
        members: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
        mut batch: tokio::task::JoinHandle<(ToolResult, bool)>,
        mut events: tokio::sync::broadcast::Receiver<(String, Event)>,
    ) -> (ToolResult, bool) {
        loop {
            if cancel.is_cancelled() {
                return batch.await.unwrap_or_else(|e| {
                    (
                        ToolResult::Text {
                            text: e.to_string(),
                        },
                        true,
                    )
                });
            }
            let members = lock(&members).clone();
            match self.pending_child_report(call_id, &members) {
                Ok(Some(child_id)) => return (ToolResult::Text { text: format!(
                    "Child session {child_id} has a queued report. It will be delivered at the next safe input boundary. All running children and pending preparations continue independently."
                ) }, false),
                Ok(None) => {},
                Err(error) => return (ToolResult::Text { text: error }, true),
            }
            tokio::select! {
                result = &mut batch => return result.unwrap_or_else(|e| (ToolResult::Text { text: format!("The delegate coordinator failed: {e}") }, true)),
                _ = cancel.cancelled() => {},
                open = async {
                    loop {
                        match events.recv().await {
                            Ok((id, Event::InputQueued { .. })) if id == self.id => return true,
                            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => return true,
                            Err(_) => return false,
                            _ => {},
                        }
                    }
                } => if !open { return batch.await.unwrap_or_else(|e| (ToolResult::Text { text: e.to_string() }, true)); }
            }
        }
    }

    /// The pool lane a child on `target` runs in: `provider:<id>` or `cli`, and its depth.
    fn lane_of(
        &self,
        target: Option<&RunTarget>,
        kind: SessionKind,
        settings: &henia_protocol::DelegationSettings,
    ) -> String {
        let default = match kind {
            SessionKind::Subagent => &settings.subagent_target,
            _ => &settings.subsession_target,
        };
        let info = self.info();
        let engine = match target.unwrap_or(default) {
            RunTarget::Henia { provider_id, .. } => format!("provider:{provider_id}"),
            RunTarget::Agent { .. } => crate::pool::CLI_LANE.to_string(),
            RunTarget::Inherit => match info.engine.kind {
                EngineKind::Agent => crate::pool::CLI_LANE.to_string(),
                EngineKind::Henia => {
                    format!("provider:{}", info.provider_id.unwrap_or_default())
                }
            },
        };
        format!("{engine}#{}", info.depth + 1)
    }

    /// Sends one message and waits for the turn it starts to end. The final answer, or why
    /// there is none. Stopping the parent stops the child.
    pub(crate) async fn run_to_end(
        self: &Arc<Self>,
        prompt: String,
        title: Option<String>,
        parent_cancel: &CancellationToken,
        // The parent's tool call, told when the child pauses for a limit.
        parent_call: Option<(&Session, &str)>,
    ) -> Result<String, String> {
        let events = self.start_child_turn(prompt, title)?;
        self.wait_child_turn(events, parent_cancel, parent_call)
            .await
    }

    fn start_child_turn(
        self: &Arc<Self>,
        prompt: String,
        title: Option<String>,
    ) -> Result<tokio::sync::broadcast::Receiver<(String, Event)>, String> {
        let events = self.shared.events.subscribe();
        self.send_message(prompt, Delivery::Queue)?;
        if let Some(title) = title {
            self.set_title(title);
        }
        Ok(events)
    }

    fn admit_persistent_child(
        self: &Arc<Self>,
        child: &Arc<Session>,
        cancel: &CancellationToken,
        prompt: String,
        title: Option<String>,
    ) -> Result<tokio::sync::broadcast::Receiver<(String, Event)>, String> {
        let lineage = self.child_admission_lineage()?;
        let _guards: Vec<_> = lineage.iter().map(|s| lock(&s.child_batches)).collect();
        if cancel.is_cancelled() {
            return Err("Stopped before it started.".into());
        }
        // The actual first prompt, not just a check before spawn, is inside the fence.
        child.start_child_turn(prompt, title)
    }

    async fn wait_child_turn(
        self: &Arc<Self>,
        mut events: tokio::sync::broadcast::Receiver<(String, Event)>,
        parent_cancel: &CancellationToken,
        parent_call: Option<(&Session, &str)>,
    ) -> Result<String, String> {
        let wait = async {
            loop {
                match events.recv().await {
                    Ok((id, Event::TurnFinished { reason, .. })) if id == self.id => return reason,
                    Ok((id, Event::TurnPaused { wait })) if id == self.id => {
                        // A rate limit on a child: fewer children of this engine at once.
                        if wait.kind != henia_protocol::LimitWaitKind::Offline {
                            let lane = match wait.engine.strip_prefix("agent:") {
                                Some(_) => crate::pool::CLI_LANE.to_string(),
                                None => wait.engine.clone(),
                            };
                            self.shared
                                .pool
                                .throttle(&format!("{lane}#{}", self.info().depth));
                        }
                        if let Some((parent, call_id)) = parent_call {
                            let until = match wait.until {
                                Some(at) => format!("until {}", local_time(at)),
                                None => "until the user continues it".into(),
                            };
                            parent.emit(Event::ToolCallOutput {
                                call_id: call_id.to_string(),
                                stream: OutputStream::Stdout,
                                chunk: format!(
                                    "\"{}\" waits for a limit of {} {until}: {}\n",
                                    self.info().title,
                                    wait.engine,
                                    wait.message
                                ),
                            });
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return TurnEnd::Error,
                }
            }
        };
        tokio::pin!(wait);
        let reason = tokio::select! {
            reason = &mut wait => reason,
            _ = parent_cancel.cancelled() => {
                self.stop();
                tokio::time::timeout(STOP_GRACE, &mut wait).await.unwrap_or(TurnEnd::Stopped)
            }
        };
        let info = self.info();
        match reason {
            TurnEnd::Finished => Ok(self.final_answer()),
            TurnEnd::Stopped => Err("Stopped.".into()),
            TurnEnd::Error => Err(info
                .last_error
                .unwrap_or_else(|| "The child ended with an error.".into())),
        }
    }

    /// The `schedule` tool: the agent sets up a prompt for later, lists or cancels them.
    pub(super) fn schedule_def(&self) -> ToolDef {
        ToolDef {
            name: SCHEDULE.into(),
            description: format!(
                "Put a prompt into this session's queue later: once after `delay_minutes`, every \
                 `every_minutes` (at least {}), or at local times given as a five-field `cron` \
                 (minute hour day month weekday, e.g. `0 9 * * 1-5`). It runs only when the session \
                 is idle. Use it when the user asks to check back later or regularly. `chain` lists \
                 engines a run moves on to at a limit, an empty balance or an outage; `mode` \
                 new_session gives every run a session of its own. `list` shows this session's \
                 schedules, `cancel` removes one.",
                crate::schedule::MIN_EVERY_MINUTES
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["create", "list", "cancel"] },
                    "prompt": { "type": "string", "description": "What to do when it runs" },
                    "delay_minutes": { "type": "integer" },
                    "every_minutes": { "type": "integer" },
                    "cron": { "type": "string", "description": "minute hour day month weekday" },
                    "name": { "type": "string", "description": "A short name for the task list" },
                    "max_runs": { "type": "integer" },
                    "schedule_id": { "type": "string" },
                    "chain": {
                        "type": "array",
                        "description": "Engines in order; empty: this session's engine",
                        "items": {
                            "type": "object",
                            "properties": {
                                "agent_id": { "type": "string", "description": "A CLI agent, e.g. claude-acp or codex-acp" },
                                "provider_id": { "type": "string" },
                                "model": { "type": "string" }
                            }
                        }
                    },
                    "mode": { "type": "string", "enum": ["continue", "new_session"] }
                },
                "required": ["action"]
            }),
        }
    }

    pub(super) async fn run_schedule(&self, call: &ToolCall) -> (ToolResult, bool) {
        #[derive(Deserialize)]
        struct Args {
            action: String,
            prompt: Option<String>,
            delay_minutes: Option<u32>,
            every_minutes: Option<u32>,
            cron: Option<String>,
            name: Option<String>,
            max_runs: Option<u32>,
            schedule_id: Option<String>,
            #[serde(default)]
            chain: Vec<ChainArg>,
            mode: Option<henia_protocol::TaskMode>,
        }
        #[derive(Deserialize)]
        struct ChainArg {
            agent_id: Option<String>,
            provider_id: Option<String>,
            model: Option<String>,
        }
        let reply = |result: Result<String, String>| match result {
            Ok(text) => (ToolResult::Text { text }, false),
            Err(text) => (ToolResult::Text { text }, true),
        };
        let args: Args = match serde_json::from_str(&call.arguments) {
            Ok(args) => args,
            Err(error) => return reply(Err(format!("Invalid arguments: {error}"))),
        };
        let shared = &self.shared;
        // Each engine of a chain is one Henia can start: a CLI agent or a model of a provider.
        let mut chain = Vec::new();
        for engine in &args.chain {
            let target =
                match (&engine.agent_id, &engine.provider_id, &engine.model) {
                    (Some(agent_id), _, model) => {
                        let known = shared
                            .custom_agents()
                            .and_then(|custom| shared.agents.launch(agent_id, &custom));
                        if let Err(error) = known {
                            return reply(Err(format!("{agent_id}: {error}")));
                        }
                        RunTarget::Agent {
                            agent_id: agent_id.clone(),
                            model: model.clone(),
                        }
                    }
                    (None, Some(provider_id), Some(model)) => {
                        if let Err(error) = shared.record(provider_id) {
                            return reply(Err(format!("{provider_id}: {error}")));
                        }
                        RunTarget::Henia {
                            provider_id: provider_id.clone(),
                            model: model.clone(),
                        }
                    }
                    _ => return reply(Err(
                        "Each engine of `chain` needs `agent_id`, or `provider_id` and `model`."
                            .into(),
                    )),
                };
            chain.push(target);
        }
        if args.action == "cancel" && self.info().permission_mode == PermissionMode::Plan {
            return reply(Err("The session is in plan mode (read only).".into()));
        }
        // A stored prompt runs later without anyone watching, so the user agrees to it first.
        if args.action == "create" {
            let mode = self.info().permission_mode;
            let mut what = match (&args.cron, args.every_minutes) {
                (Some(cron), _) => format!(
                    "at {cron} (cron): {}",
                    args.prompt.clone().unwrap_or_default()
                ),
                (None, Some(every)) => format!(
                    "every {every} min: {}",
                    args.prompt.clone().unwrap_or_default()
                ),
                (None, None) => format!(
                    "in {} min: {}",
                    args.delay_minutes.unwrap_or_default(),
                    args.prompt.clone().unwrap_or_default()
                ),
            };
            if !chain.is_empty() {
                let engines: Vec<String> = chain.iter().map(engine_name).collect();
                what.push_str(&format!(" (engines: {})", engines.join(", ")));
            }
            if args.mode == Some(henia_protocol::TaskMode::NewSession) {
                what.push_str(" (a new session each run)");
            }
            let allowed = match mode {
                PermissionMode::FullAccess => true,
                PermissionMode::Plan => {
                    return reply(Err("The session is in plan mode (read only).".into()))
                }
                _ => {
                    let request = PermissionRequest {
                        request_id: crate::new_id(),
                        call_id: call.id.clone(),
                        tool: SCHEDULE.into(),
                        kind: PermissionKind::Command,
                        command: Some(what),
                        path: None,
                        paths: Vec::new(),
                        paths_incomplete: false,
                        can_always: false,
                        title: Some("Run a prompt later".into()),
                        scope: None,
                        secret: None,
                    };
                    matches!(
                        self.ask_user(request).await,
                        Some(
                            PermissionDecision::AllowOnce | PermissionDecision::AllowAlways { .. }
                        )
                    )
                }
            };
            if !allowed {
                return reply(Err("The user did not allow this schedule.".into()));
            }
        }
        let result = {
            let _guard = lock(&shared.schedules_lock);
            match args.action.as_str() {
                "create" => crate::schedule::create(
                    &shared.store,
                    henia_protocol::NewSchedule {
                        session_id: self.id.clone(),
                        prompt: args.prompt.unwrap_or_default(),
                        at: None,
                        delay_minutes: args.delay_minutes,
                        every_minutes: args.every_minutes,
                        max_runs: args.max_runs,
                        expires_at: None,
                        name: args.name,
                        kind: args
                            .cron
                            .map(|expr| henia_protocol::ScheduleKind::Cron { expr }),
                        mode: args.mode,
                        chain,
                        ..Default::default()
                    },
                    "agent",
                    shared.clock.now_ms(),
                    crate::schedule::Origin {
                        project_path: self.info().project_path,
                        permission_mode: Some(self.info().permission_mode),
                    },
                )
                .map(|schedule| {
                    self.emit(Event::ScheduleUpdated {
                        schedule: schedule.clone(),
                    });
                    format!(
                        "Scheduled {} for {}.",
                        schedule.id,
                        local_time(schedule.next_run)
                    )
                }),
                "list" => Ok({
                    let lines: Vec<String> = crate::schedule::load(&shared.store)
                        .into_iter()
                        .filter(|s| s.session_id == self.id)
                        .map(|s| {
                            let engines: Vec<String> = s.chain.iter().map(engine_name).collect();
                            let chain = if engines.is_empty() {
                                String::new()
                            } else {
                                format!(", engines {}", engines.join(" > "))
                            };
                            format!(
                                "{}: next {}, every {:?} min{chain}, \"{}\"",
                                s.id,
                                local_time(s.next_run),
                                s.every_minutes,
                                s.prompt
                            )
                        })
                        .collect();
                    if lines.is_empty() {
                        "No schedules.".into()
                    } else {
                        lines.join("\n")
                    }
                }),
                // Only this session's own schedule, checked before anything is removed.
                "cancel" => crate::schedule::cancel_for(
                    &shared.store,
                    args.schedule_id.as_deref().unwrap_or_default(),
                    &self.id,
                )
                .map(|removed| {
                    self.emit(Event::ScheduleRemoved {
                        schedule_id: removed.id.clone(),
                    });
                    format!("Cancelled {}.", removed.id)
                }),
                other => Err(format!("Unknown action `{other}`.")),
            }
        };
        shared.schedules_changed.notify_one();
        reply(result)
    }

    /// Calls a tool of an MCP server. What a tool does is only the server's word, so its
    /// "read-only" hint grants nothing: plan mode refuses, full access allows, else an
    /// "always" rule for this tool of this server, or the user's answer.
    pub(super) async fn run_mcp(
        &self,
        call: &ToolCall,
        secrets: &[henia_protocol::SecretInfo],
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let failed = |text: String| (ToolResult::Text { text }, true);
        let Some((server_id, tool)) = self.shared.mcp.find(&call.name) else {
            return failed(format!(
                "There is no MCP tool named `{}` any more.",
                call.name
            ));
        };
        let arguments: Value = match serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        }) {
            Ok(arguments) => arguments,
            Err(error) => return failed(format!("The arguments are not valid JSON ({error}).")),
        };
        let info = self.info();
        let rules = self
            .shared
            .store
            .rules(&info.project_path)
            .unwrap_or_default();
        let rule = crate::mcp::rule_name(&server_id, &tool.name);
        // Reading long-term memory changes nothing: Henia's own list of its read tools,
        // not the server's hint, lets them run without a question.
        let memory_read = server_id == crate::memory::SERVER_ID
            && crate::memory::READ_TOOLS.contains(&tool.name.as_str());
        let allowed = match info.permission_mode {
            PermissionMode::FullAccess => true,
            _ if memory_read => true,
            PermissionMode::Plan => {
                return failed(
                    "The session is in plan mode (read only), and this tool may change things."
                        .into(),
                )
            }
            _ if rules.iter().any(|r| r.trim() == rule) => true,
            _ => {
                let mut shown = arguments.to_string();
                if shown.chars().count() > 300 {
                    shown = shown.chars().take(300).collect::<String>() + "...";
                }
                let request = PermissionRequest {
                    request_id: crate::new_id(),
                    call_id: call.id.clone(),
                    tool: call.name.clone(),
                    kind: PermissionKind::Tool,
                    command: Some(format!("{} {shown}", call.name)),
                    path: None,
                    paths: Vec::new(),
                    paths_incomplete: false,
                    can_always: true,
                    title: Some(tool.description.chars().take(200).collect()),
                    scope: None,
                    secret: None,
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
        if cancel.is_cancelled() {
            return failed("Stopped by the user.".into());
        }
        let mut arguments = arguments;
        self.reveal_args(&call.name, &mut arguments, secrets);
        let media_input = arguments.clone();
        let mut answer = self
            .shared
            .mcp
            .call_media(&server_id, &tool.name, arguments.clone())
            .await;
        // Memory's access token ran out while Henia was running: renewed once, then the
        // call is tried again. A sign-in that cannot be renewed shows as expired.
        let refused = crate::mcp::McpError::Unauthorized {
            resource_metadata: None,
        }
        .to_string();
        if server_id == crate::memory::SERVER_ID
            && answer.as_ref().err().is_some_and(|error| {
                error == &refused || error.trim().eq_ignore_ascii_case("Authentication required")
            })
            && crate::memory::renew(&self.shared).await
        {
            answer = self
                .shared
                .mcp
                .call_media(&server_id, &tool.name, arguments)
                .await;
        }
        if server_id == crate::memory::SERVER_ID && crate::memory::is_save(&tool.name) {
            crate::memory::after_save(
                &self.shared,
                answer.as_ref().map(|_| ()).map_err(String::as_str),
            );
        }
        match answer {
            Ok((text, raw)) => {
                let mut content = raw["content"].as_array().cloned().unwrap_or_default();
                if matches!(
                    tool.name.to_ascii_lowercase().as_str(),
                    "read" | "read_image" | "view_image" | "read_media_file"
                ) {
                    crate::agent_media::hide_attachment_read(
                        std::path::Path::new(&info.project_path),
                        &self.shared.data_dir,
                        &self.id,
                        &media_input,
                        &mut content,
                    );
                }
                let result = crate::agent_media::result(
                    std::path::Path::new(&info.project_path),
                    &self.shared.data_dir,
                    &self.id,
                    &content,
                    &raw["structuredContent"],
                    None,
                    text.clone(),
                )
                .unwrap_or(ToolResult::Text { text });
                (result, false)
            }
            Err(error) => failed(error),
        }
    }

    /// An isolated copy of the project for one child of this session.
    async fn make_copy(
        &self,
        project: &str,
        title: &str,
        copy_skips: Vec<String>,
    ) -> Result<henia_protocol::Workspace, String> {
        crate::attempts::make_copy(&self.shared, project, &self.id, title, copy_skips).await
    }

    fn final_answer(&self) -> String {
        let data = lock(&self.data);
        data.messages
            .iter()
            .rev()
            .find(|m| m.role == Role::Assistant && !m.text.trim().is_empty())
            .map(|m| m.text.clone())
            .unwrap_or_else(|| "(The child finished without a written answer.)".into())
    }

    /// Subagents of one parent never change the same file: the first to change a file holds
    /// it until it finishes, the others get an error naming the holder.
    pub(super) fn claim(&self, path: &str) -> Result<(), String> {
        let info = self.info();
        if info.kind != SessionKind::Subagent {
            return Ok(());
        }
        let resolved = tools::resolve(Path::new(&info.project_path), path).0;
        let mut claims = lock(&self.shared.claims);
        match claims.get(&resolved) {
            Some(holder) if *holder != self.id => {
                let holder_title = self
                    .shared
                    .session(holder)
                    .map(|s| s.info().title)
                    .unwrap_or_else(|_| holder.clone());
                Err(format!(
                    "{path} is being changed by another subagent (\"{holder_title}\") until it finishes. \
                     Leave this file to it and say so in your report."
                ))
            }
            _ => {
                claims.insert(resolved, self.id.clone());
                Ok(())
            }
        }
    }
}

/// An engine of a chain as the agent names it.
fn engine_name(target: &RunTarget) -> String {
    match target {
        RunTarget::Agent { agent_id, model } => match model {
            Some(model) => format!("{agent_id} ({model})"),
            None => agent_id.clone(),
        },
        RunTarget::Henia { provider_id, model } => format!("{provider_id}/{model}"),
        RunTarget::Inherit => "this session's engine".into(),
    }
}

#[cfg(test)]
mod safequeue_tests {
    use super::*;
    use henia_protocol::{MessageOrigin, QueuedInput};
    use std::collections::HashSet;
    use tokio::sync::Notify;

    async fn family() -> (
        Arc<crate::App>,
        Arc<Session>,
        Arc<Session>,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.txt"), "copy me").unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().join("data"),
            portable: true,
        })
        .unwrap();
        let shared = app.shared();
        app.handle(henia_protocol::Command::SaveProvider {
            provider: henia_protocol::ProviderInput {
                id: Some("fixture".into()),
                name: "Unused fixture".into(),
                kind: henia_protocol::ProviderKind::OpenaiCompatible,
                base_url: "http://127.0.0.1:1".into(),
                api_key: None,
                role: Default::default(),
            },
        })
        .await
        .unwrap();
        let parent = shared
            .create_session(NewSession {
                group_id: None,
                project_path: dir.path().display().to_string(),
                agent_id: None,
                target: Some(RunTarget::Henia {
                    provider_id: "fixture".into(),
                    model: "unused".into(),
                }),
                parent: None,
                kind: SessionKind::Main,
                parent_call_id: None,
                agent_type: None,
                workspace_id: None,
            })
            .await
            .unwrap();
        let child = make_child(&parent, "batch").await;
        (app, parent, child, dir)
    }

    async fn make_child(parent: &Arc<Session>, call: &str) -> Arc<Session> {
        parent
            .shared
            .create_session(NewSession {
                group_id: None,
                project_path: parent.info().project_path,
                agent_id: None,
                target: None,
                parent: Some(parent.clone()),
                kind: SessionKind::Subsession,
                parent_call_id: Some(call.into()),
                agent_type: None,
                workspace_id: None,
            })
            .await
            .unwrap()
    }

    fn queue(parent: &Session, id: &str, origin: Option<MessageOrigin>) {
        let input = QueuedInput {
            queue_id: id.into(),
            text: format!("report {id}"),
            origin,
        };
        lock(&parent.data).queue.push_back(input.clone());
        parent.emit(Event::InputQueued {
            queue_id: input.queue_id,
            text: input.text,
            origin: input.origin,
        });
    }

    fn origin(child: &Session) -> Option<MessageOrigin> {
        Some(MessageOrigin::ChildReport {
            child_session_id: child.id.clone(),
            title: "attention".into(),
            status: henia_protocol::SessionState::Running,
        })
    }

    fn stop_all_call() -> ToolCall {
        ToolCall {
            id: "stop-all".into(),
            name: "child_sessions".into(),
            arguments: json!({"action":"stop_all"}).to_string(),
        }
    }

    #[tokio::test]
    async fn safequeue_final_admission_stop_all_wins_before_first_prompt() {
        let (app, parent, child, _dir) = family().await;
        let registration = parent
            .register_child_batch(&CancellationToken::new())
            .unwrap();
        let cancelled = registration.cancel.clone();
        let (ready, waiting) = tokio::sync::oneshot::channel();
        let (release, gate) = tokio::sync::oneshot::channel();
        let admitting_parent = parent.clone();
        let admitting_child = child.clone();
        let admission = tokio::spawn(async move {
            // Creation has completed, but the real synchronous admission has not started.
            ready.send(()).unwrap();
            gate.await.unwrap();
            let result = admitting_parent.admit_persistent_child(
                &admitting_child,
                &registration.cancel,
                "Must never be sent".into(),
                None,
            );
            drop(registration);
            result.is_ok()
        });
        waiting.await.unwrap();
        let stop = parent
            .run_children(&stop_all_call(), &CancellationToken::new())
            .await;
        release.send(()).unwrap();
        let admitted = admission.await.unwrap();
        let snapshot = child.snapshot();
        let registry_empty = lock(&parent.child_batches).is_empty();
        app.close().await;
        assert!(!stop.1);
        assert!(cancelled.is_cancelled());
        assert!(!admitted);
        assert!(
            snapshot.messages.is_empty(),
            "StopAll must fence the actual first send_message"
        );
        assert_eq!(snapshot.info.state, henia_protocol::SessionState::Idle);
        assert!(
            registry_empty,
            "the coordinator's RAII registration must be removed"
        );
    }

    #[tokio::test]
    async fn safequeue_final_admission_wins_stop_all_snapshots_and_stops_started_child() {
        let (app, parent, child, _dir) = family().await;
        let registration = parent
            .register_child_batch(&CancellationToken::new())
            .unwrap();
        let (release, gate) = tokio::sync::oneshot::channel();
        let stopping_parent = parent.clone();
        let stopper = tokio::spawn(async move {
            gate.await.unwrap();
            stopping_parent
                .run_children(&stop_all_call(), &CancellationToken::new())
                .await
        });
        let _events = parent
            .admit_persistent_child(
                &child,
                &registration.cancel,
                "Admitted before StopAll".into(),
                None,
            )
            .unwrap();
        let turn_cancel = lock(&child.data).cancel.clone().unwrap();
        let before = child.snapshot();
        release.send(()).unwrap();
        let stop = stopper.await.unwrap();
        drop(registration);
        let registry_empty = lock(&parent.child_batches).is_empty();
        app.close().await;
        assert!(!stop.1);
        let ToolResult::Text { text } = stop.0 else {
            panic!("stop result")
        };
        let result: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(result["stop_requested"], json!([child.id]));
        assert_eq!(
            before
                .messages
                .iter()
                .filter(|m| m.role == henia_protocol::Role::User)
                .count(),
            1
        );
        assert!(
            turn_cancel.is_cancelled(),
            "StopAll must cancel the admitted turn token"
        );
        assert!(registry_empty);
    }

    #[tokio::test]
    async fn safequeue_stop_all_cancels_descendant_batches_but_allows_new_registration() {
        let (app, parent, child, _dir) = family().await;
        let registration = parent
            .register_child_batch(&CancellationToken::new())
            .unwrap();
        let nested = child
            .register_child_batch(&CancellationToken::new())
            .unwrap();
        let stop = parent
            .run_children(&stop_all_call(), &CancellationToken::new())
            .await;
        let cancelled = registration.cancel.is_cancelled() && nested.cancel.is_cancelled();
        drop(registration);
        drop(nested);
        let fresh = child
            .register_child_batch(&CancellationToken::new())
            .unwrap();
        let allowed = !fresh.cancel.is_cancelled();
        drop(fresh);
        let empty = lock(&parent.child_batches).is_empty() && lock(&child.child_batches).is_empty();
        app.close().await;
        assert!(!stop.1);
        assert!(cancelled);
        assert!(allowed);
        assert!(empty);
    }

    #[tokio::test]
    async fn safequeue_report_does_not_interrupt_an_open_parent_tool() {
        let (app, parent, child, _dir) = family().await;
        let cancel = CancellationToken::new();
        lock(&parent.data).cancel = Some(cancel.clone());
        let finished = Arc::new(Notify::new());
        let signal = finished.clone();
        let running = parent.clone();
        let tool = tokio::spawn(async move {
            tokio::select! {
                _ = running.urgent_requested() => false,
                _ = signal.notified() => true,
            }
        });
        let id = child
            .report_parent_attention("Need review")
            .unwrap()
            .unwrap();
        let urgent = parent.urgent_pending();
        finished.notify_one();
        let completed = tool.await.unwrap();
        let pending = parent.snapshot().queued;
        let board = crate::board::view(&parent.shared, &parent.info().project_path);
        app.close().await;
        assert!(completed);
        assert!(!urgent);
        assert_eq!(pending[0].queue_id, id);
        assert!(!board.posts.is_empty());
    }

    #[tokio::test]
    async fn safequeue_pending_filter_preserves_both_reports_for_exactly_once_normal_delivery() {
        let (app, parent, child, _dir) = family().await;
        let old = make_child(&parent, "old-call").await;
        let outside = make_child(&parent, "batch").await;
        let foreign = make_child(&child, "batch").await;
        queue(&parent, "user", Some(MessageOrigin::User));
        queue(&parent, "legacy", None);
        queue(&parent, "old", origin(&old));
        queue(&parent, "foreign", origin(&foreign));
        queue(&parent, "outside-batch", origin(&outside));
        let members = HashSet::from([child.id.clone(), old.id.clone(), foreign.id.clone()]);
        let unmatched = parent.pending_child_report("batch", &members).unwrap();
        queue(&parent, "one", origin(&child));
        queue(&parent, "two", origin(&child));
        let first = parent.pending_child_report("batch", &members).unwrap();
        let repeated = parent.pending_child_report("batch", &members).unwrap();
        let pending = parent.shared.store.load_queued(&parent.id).unwrap();
        parent.deliver_queue().unwrap();
        parent.deliver_queue().unwrap();
        app.close().await;
        let events = parent.shared.store.load_events(&parent.id).unwrap();
        assert!(unmatched.is_none());
        assert_eq!(first.as_deref(), Some(child.id.as_str()));
        assert_eq!(repeated, first);
        assert_eq!(
            pending
                .iter()
                .map(|q| q.queue_id.as_str())
                .collect::<Vec<_>>(),
            [
                "user",
                "legacy",
                "old",
                "foreign",
                "outside-batch",
                "one",
                "two"
            ]
        );
        assert!(!events
            .iter()
            .any(|e| matches!(e.event, Event::InputCancelled { .. })));
        for id in ["one", "two"] {
            assert_eq!(events.iter().filter(|e| matches!(&e.event, Event::InputDelivered {queue_id:Some(q),..} if q == id)).count(), 1);
        }
        assert!(parent
            .shared
            .store
            .load_queued(&parent.id)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn safequeue_pending_observation_races_normal_delivery_without_consuming_input() {
        let (app, parent, child, _dir) = family().await;
        queue(&parent, "report", origin(&child));
        queue(&parent, "user", Some(MessageOrigin::User));
        let barrier = std::sync::Barrier::new(2);
        let members = HashSet::from([child.id.clone()]);
        let observed = std::thread::scope(|threads| {
            let handle = threads.spawn(|| {
                barrier.wait();
                parent.pending_child_report("batch", &members).unwrap()
            });
            barrier.wait();
            parent.deliver_queue().unwrap();
            handle.join().unwrap()
        });
        app.close().await;
        let events = parent.shared.store.load_events(&parent.id).unwrap();
        assert!(observed.is_none() || observed.as_deref() == Some(child.id.as_str()));
        for id in ["report", "user"] {
            assert_eq!(events.iter().filter(|e| matches!(&e.event, Event::InputDelivered {queue_id:Some(q),..} if q == id)).count(), 1);
        }
        assert!(!events
            .iter()
            .any(|e| matches!(e.event, Event::InputCancelled { .. })));
        assert!(parent
            .shared
            .store
            .load_queued(&parent.id)
            .unwrap()
            .is_empty());
    }

    #[tokio::test]
    async fn safequeue_lagged_wakeup_rescans_persisted_pending_queue() {
        let (app, parent, child, _dir) = family().await;
        let (wake, events) = tokio::sync::broadcast::channel(1);
        let members = Arc::new(std::sync::Mutex::new(HashSet::from([child.id.clone()])));
        let release = Arc::new(Notify::new());
        let gate = release.clone();
        let (completed, done) = tokio::sync::oneshot::channel();
        let coordinator = tokio::spawn(async move {
            gate.notified().await;
            completed.send(()).unwrap();
            (
                ToolResult::Text {
                    text: "complete".into(),
                },
                false,
            )
        });
        let cancel = CancellationToken::new();
        let waiting = parent.wait_persistent_batch("batch", &cancel, members, coordinator, events);
        tokio::pin!(waiting);
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(waiting.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        queue(&parent, "pending", origin(&child));
        for _ in 0..3 {
            wake.send((
                "foreign".into(),
                Event::InputSentNow {
                    queue_id: "irrelevant".into(),
                },
            ))
            .unwrap();
        }
        let result = waiting.await;
        release.notify_one();
        done.await.unwrap();
        let queued = parent.shared.store.load_queued(&parent.id).unwrap();
        app.close().await;
        assert!(!result.1);
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].queue_id, "pending");
    }

    #[tokio::test]
    async fn safequeue_early_attention_keeps_the_coordinator_and_copy_preparation_alive() {
        let (app, parent, child, _dir) = family().await;
        queue(&parent, "early", origin(&child));
        queue(&parent, "unclaimed", origin(&child));
        let events = parent.shared.events.subscribe();
        let members = Arc::new(std::sync::Mutex::new(HashSet::from([child.id.clone()])));
        let prepare = Arc::new(Notify::new());
        let gate = prepare.clone();
        let (completed, done) = tokio::sync::oneshot::channel();
        let owner = parent.clone();
        let coordinator = tokio::spawn(async move {
            gate.notified().await;
            let copy = owner
                .make_copy(
                    &owner.info().project_path,
                    "pending preparation",
                    vec!["data".into()],
                )
                .await
                .unwrap();
            let copied = std::path::Path::new(&copy.path).join("notes.txt").exists();
            crate::attempts::drop_copy(&owner.shared, copy).await;
            completed.send(copied).unwrap();
            (
                ToolResult::Text {
                    text: "batch complete".into(),
                },
                false,
            )
        });
        let result = parent
            .wait_persistent_batch(
                "batch",
                &CancellationToken::new(),
                members,
                coordinator,
                events,
            )
            .await;
        prepare.notify_one();
        let copied = tokio::time::timeout(Duration::from_secs(10), done)
            .await
            .unwrap()
            .unwrap();
        let queued = parent.shared.store.load_queued(&parent.id).unwrap();
        app.close().await;
        assert!(copied);
        assert!(!result.1);
        let ToolResult::Text { text } = result.0 else {
            panic!("text")
        };
        assert!(text.contains(&child.id));
        assert!(text.contains("queued report"));
        assert!(!text.contains("report early"));
        assert!(!text.contains("report unclaimed"));
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[0].queue_id, "early");
        assert_eq!(queued[1].queue_id, "unclaimed");
    }
}
