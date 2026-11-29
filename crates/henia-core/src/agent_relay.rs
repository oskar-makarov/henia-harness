//! The relay between engines. When the engine of a session hits a limit, the same task
//! goes on on another engine or subscription: the session keeps its id and history, its
//! engine is replaced, and the new engine gets a handoff package (a summary, the goal and
//! plan, changed files, commands and open questions). A CLI agent gets the package as its
//! first prompt; Henia's own loop already has the history and gets the package only when
//! the previous engine was a CLI agent, whose own context Henia never saw.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use henia_protocol::{
    EngineInfo, EngineKind, Event, Handoff, HandoffReason, LimitWait, LimitWaitKind, Message,
    PlanItem, PlanStatus, PromptControl, RelayReturn, Role, RunTarget, SessionState, SwitchCause,
    TaskSwitch,
};
use henia_provider::{ChatMessage, ChatRequest};

use super::{blank_message, compact, result_text, Session};
use crate::{lock, new_id, now_ms};

const GOAL_CHARS: usize = 1_500;
const SUMMARY_CHARS: usize = 4_000;
const DIFF_CHARS: usize = 3_000;
const COMMANDS: usize = 10;
const QUESTIONS: usize = 5;
/// Automatic handoffs in one turn, so two limited engines do not pass a task back and forth.
const MAX_AUTO_HANDOFFS: u32 = 3;
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(90);
/// The purpose of the handoff summary's request in the usage records.
pub(crate) const RELAY_PURPOSE: &str = "relay summary";

fn clip(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    format!("{head} [...]")
}

/// What a session was doing, for the engine that takes it over.
pub struct PackageInput<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub reason: &'a str,
    pub messages: &'a [Message],
    pub plan: &'a [PlanItem],
    /// A summary of the conversation: the compaction summary or one written for this.
    pub summary: Option<&'a str>,
    /// `git diff --stat` and a short diff, when the project is a git repository.
    pub diff: Option<&'a str>,
}

/// The handoff package as text. Every section is capped.
pub fn package(input: &PackageInput<'_>) -> String {
    let users: Vec<&Message> = input
        .messages
        .iter()
        .filter(|m| m.role == Role::User && !m.text.trim().is_empty())
        .collect();
    let mut out = vec![
        format!("# Handoff from {} to {}", input.from, input.to),
        String::new(),
        format!(
            "You take over a task another engine was working on in this project. It stopped: {}. \
             Continue the same task from where it stopped; do not start over. Check the files \
             before you rely on this summary.",
            input.reason
        ),
    ];
    if let Some(goal) = users.first() {
        out.push(format!("\n## Goal\n{}", clip(&goal.text, GOAL_CHARS)));
    }
    if users.len() > 1 {
        let last = users[users.len() - 1];
        out.push(format!(
            "\n## Latest request\n{}",
            clip(&last.text, GOAL_CHARS)
        ));
    }
    let summary = match input.summary {
        Some(summary) => clip(summary, SUMMARY_CHARS),
        None => digest(input.messages),
    };
    if !summary.is_empty() {
        out.push(format!("\n## Summary of the conversation\n{summary}"));
    }
    if !input.plan.is_empty() {
        let items: Vec<String> = input
            .plan
            .iter()
            .map(|item| {
                let mark = match item.status {
                    PlanStatus::Completed => "x",
                    PlanStatus::InProgress => "~",
                    PlanStatus::Pending => " ",
                };
                format!("- [{mark}] {}", item.content)
            })
            .collect();
        out.push(format!("\n## Plan\n{}", items.join("\n")));
    }
    let files = changed_files(input.messages);
    match input.diff {
        Some(diff) if !diff.trim().is_empty() => {
            out.push(format!(
                "\n## Changed files\n```diff\n{}\n```",
                clip(diff, DIFF_CHARS)
            ));
        }
        _ if !files.is_empty() => {
            out.push(format!("\n## Changed files\n- {}", files.join("\n- ")));
        }
        _ => {}
    }
    let commands = commands(input.messages);
    if !commands.is_empty() {
        out.push(format!("\n## Commands run\n{}", commands.join("\n")));
    }
    let questions = open_questions(input.messages);
    if !questions.is_empty() {
        out.push(format!("\n## Open questions\n- {}", questions.join("\n- ")));
    }
    out.join("\n")
}

/// Without a summary: the last things the engine said, newest last.
fn digest(messages: &[Message]) -> String {
    let said: Vec<String> = messages
        .iter()
        .filter(|m| m.role == Role::Assistant && !m.text.trim().is_empty())
        .map(|m| format!("- {}", clip(&m.text, 600)))
        .collect();
    let start = said.len().saturating_sub(6);
    clip(&said[start..].join("\n"), SUMMARY_CHARS)
}

fn argument(call: &henia_protocol::ToolCall, key: &str) -> Option<String> {
    let args: serde_json::Value = serde_json::from_str(&call.arguments).ok()?;
    args[key].as_str().map(str::to_string)
}

fn changed_files(messages: &[Message]) -> Vec<String> {
    let mut files: Vec<String> = Vec::new();
    for call in messages.iter().flat_map(|m| &m.tool_calls) {
        if matches!(
            call.name.as_str(),
            "edit_file" | "write_file" | "apply_patch"
        ) {
            if let Some(path) = argument(call, "path") {
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
    }
    files
}

fn commands(messages: &[Message]) -> Vec<String> {
    let mut lines = Vec::new();
    for (i, message) in messages.iter().enumerate() {
        for call in message.tool_calls.iter().filter(|c| c.name == "shell") {
            let Some(command) = argument(call, "command") else {
                continue;
            };
            let result = messages[i..]
                .iter()
                .find(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some(&call.id));
            let outcome = match result {
                Some(r) => {
                    let text = result_text(r);
                    let text = text.trim_start().trim_start_matches("Error:");
                    let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    let status = if r.is_error { "failed" } else { "ok" };
                    format!("{status}: {}", clip(first, 160))
                }
                None => "no result".into(),
            };
            lines.push(format!("- `{}` -> {outcome}", clip(&command, 200)));
        }
    }
    let start = lines.len().saturating_sub(COMMANDS);
    lines.split_off(start)
}

/// Questions in the engine's last answer: what it was waiting to hear.
fn open_questions(messages: &[Message]) -> Vec<String> {
    let Some(last) = messages
        .iter()
        .rev()
        .find(|m| m.role == Role::Assistant && !m.text.trim().is_empty())
    else {
        return Vec::new();
    };
    last.text
        .lines()
        .map(|l| l.trim().trim_start_matches(['-', '*', ' ']).trim())
        .filter(|l| l.ends_with('?') && l.len() > 3)
        .take(QUESTIONS)
        .map(|l| clip(l, 300))
        .collect()
}

/// `git diff --stat` and the start of the diff, `None` outside a repository.
fn git_diff(project: &Path) -> Option<String> {
    let stat = crate::safe_git::diff(project, &["--stat"])?;
    if stat.trim().is_empty() {
        return Some(String::new());
    }
    let diff = crate::safe_git::diff(project, &[]).unwrap_or_default();
    Some(format!(
        "{}
{}",
        stat.trim_end(),
        clip(&diff, DIFF_CHARS)
    ))
}

/// Tools that only read: a step after them is simple.
const READ_TOOLS: [&str; 6] = [
    "read_file",
    "list_dir",
    "glob",
    "grep",
    "web_search",
    "web_fetch",
];

/// The rule of budget routing: the history ends with the results of a step whose calls
/// all only read, and none of them failed.
pub fn simple_step(messages: &[Message]) -> bool {
    let Some(step) = messages.iter().rposition(|m| m.role == Role::Assistant) else {
        return false;
    };
    let calls = &messages[step].tool_calls;
    let results = &messages[step + 1..];
    !calls.is_empty()
        && calls.iter().all(|c| READ_TOOLS.contains(&c.name.as_str()))
        && results.len() == calls.len()
        && results.iter().all(|r| r.role == Role::Tool && !r.is_error)
}

impl Session {
    /// `provider:<id>` or `agent:<id>` and a readable name, of the engine it runs on now.
    pub(crate) fn engine_now(&self) -> (String, String, Option<RunTarget>) {
        let info = self.info();
        match info.engine.kind {
            EngineKind::Agent => {
                let id = info.engine.agent_id.clone().unwrap_or_default();
                let name = info.engine.agent_name.clone().unwrap_or_else(|| id.clone());
                let target = RunTarget::Agent {
                    agent_id: id.clone(),
                    model: lock(&self.data).agent_model.clone(),
                };
                (format!("agent:{id}"), name, Some(target))
            }
            EngineKind::Henia => {
                let provider = info.provider_id.clone().unwrap_or_default();
                let model = info.model.clone().unwrap_or_default();
                let name = info
                    .model_info
                    .as_ref()
                    .and_then(|m| m.name.clone())
                    .unwrap_or_else(|| model.clone());
                let target = info.model.clone().map(|model| RunTarget::Henia {
                    provider_id: provider.clone(),
                    model,
                });
                (format!("provider:{provider}"), name, target)
            }
        }
    }

    /// A summary for the package: the compaction summary when there is one, else written
    /// by the new engine if it is Henia's own, else by the compaction model. Never by the
    /// engine that hit the limit. `None`: the package falls back to the last answers.
    async fn handoff_summary(&self, to: &RunTarget, limited_engine: &str) -> Option<String> {
        let (messages, compaction) = {
            let data = lock(&self.data);
            (data.messages.clone(), data.compaction.clone())
        };
        if let Some(compaction) = compaction {
            return Some(compaction.summary);
        }
        if messages.len() < 3 {
            return None;
        }
        let settings = compact::settings(&self.shared.store);
        let writer = match (to, settings.provider_id, settings.model) {
            (RunTarget::Henia { provider_id, model }, _, _) => {
                Some((provider_id.clone(), model.clone()))
            }
            (_, Some(provider), Some(model)) => Some((provider, model)),
            _ => None,
        }
        .filter(|(provider, _)| format!("provider:{provider}") != limited_engine)?;
        let (provider, _) = self.shared.provider(&writer.0).ok()?;
        let (provider_id, model) = writer;
        let body = provider.chat_body(&ChatRequest {
            model: model.clone(),
            messages: vec![
                ChatMessage::System(compact::PROMPT.into()),
                ChatMessage::User(compact::transcript(None, &messages, 60_000)),
            ],
            tools: Vec::new(),
        });
        let mut ignore = |_: henia_provider::Delta<'_>| {};
        let _waiting_for_summary = self.shared.pool.suspend_work(&self.id);
        let cancel = lock(&self.data).cancel.clone().unwrap_or_default();
        let _work = self
            .shared
            .pool
            .acquire_resource(
                &format!("summary:{}", self.id),
                crate::resource::Kind::Work,
                &cancel,
            )
            .await
            .ok()?;
        let answer =
            tokio::time::timeout(SUMMARY_TIMEOUT, provider.stream_chat(&body, &mut ignore))
                .await
                .ok()?
                .ok()?;
        // The summary is spending like any other request: its own row in the session.
        let usage = answer.usage.unwrap_or_default();
        let (cost_usd, cost_source) = crate::usage::cost(
            answer.cost_usd,
            self.shared.stored_model_info(&provider_id, &model).as_ref(),
            usage.prompt_tokens,
            usage.completion_tokens,
        );
        self.shared.record_usage(henia_protocol::UsageRecord {
            at: crate::now_ms(),
            session_id: self.id.clone(),
            engine: format!("provider:{provider_id}"),
            model: Some(model),
            input_tokens: usage.prompt_tokens,
            output_tokens: usage.completion_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            cached_tokens: answer.cached_tokens,
            cost_usd,
            cost_source,
            schedule_id: lock(&self.data).schedule_id.clone(),
            purpose: Some(RELAY_PURPOSE.into()),
            ..Default::default()
        });
        (!answer.text.trim().is_empty()).then_some(answer.text)
    }

    /// A readable name of a target and its engine key.
    pub(crate) fn target_label(&self, target: &RunTarget) -> Result<(String, String), String> {
        match target {
            RunTarget::Henia { provider_id, model } => {
                self.shared.record(provider_id)?;
                let name = self
                    .shared
                    .stored_model_info(provider_id, model)
                    .and_then(|m| m.name)
                    .unwrap_or_else(|| model.clone());
                Ok((format!("provider:{provider_id}"), name))
            }
            RunTarget::Agent { agent_id, .. } => {
                let launch = self
                    .shared
                    .agents
                    .launch(agent_id, &self.shared.custom_agents()?)?;
                Ok((format!("agent:{agent_id}"), launch.name))
            }
            RunTarget::Inherit => Err("Pick an engine to continue on.".into()),
        }
    }

    /// Moves the session to `target` and goes on with its task there. A turn paused at
    /// a limit continues at once; an idle session sends its next message there.
    pub async fn switch_engine(
        self: &Arc<Self>,
        target: RunTarget,
        reason: HandoffReason,
    ) -> Result<(), String> {
        self.switch_engine_for(target, reason, None).await
    }

    /// `switch_engine` with what made a task's run go on elsewhere.
    pub(crate) async fn switch_engine_for(
        self: &Arc<Self>,
        target: RunTarget,
        reason: HandoffReason,
        cause: Option<SwitchCause>,
    ) -> Result<(), String> {
        // Serialize startup with switching so old settings cannot win a race.
        let connecting = self.connecting.lock().await;
        let info = self.info();
        if info.state == SessionState::Running || info.state == SessionState::WaitingForUser {
            return Err("Stop the running turn first, or wait until it pauses.".into());
        }
        let (from_engine, from_label, from_target) = self.engine_now();
        let (to_engine, to_label) = self.target_label(&target)?;
        let same = match (&target, &from_target) {
            (RunTarget::Agent { agent_id, .. }, Some(RunTarget::Agent { agent_id: a, .. })) => {
                agent_id == a
            }
            (t, Some(f)) => t == f,
            _ => false,
        };
        if same {
            return Err("The session already runs on this engine.".into());
        }
        let wait = info.limit_wait.clone();
        let why = match (&wait, reason) {
            (Some(wait), _) if cause == Some(SwitchCause::Unavailable) => {
                format!("{from_label} is unavailable ({})", clip(&wait.message, 200))
            }
            (Some(_), _) if cause == Some(SwitchCause::Balance) => {
                format!("{from_label} has no balance or credits left")
            }
            (Some(wait), _) => format!("{from_label} hit a limit ({})", clip(&wait.message, 200)),
            (None, HandoffReason::Role) => format!("the session moved on from {from_label}"),
            (None, _) => format!("the user moved the session from {from_label}"),
        };
        // Henia's own loop keeps the history: no package goes to it from Henia, so no
        // summary is paid for.
        let needs_package =
            from_engine.starts_with("agent:") || matches!(target, RunTarget::Agent { .. });
        let summary = match needs_package {
            true => self.handoff_summary(&target, &from_engine).await,
            false => None,
        };
        let diff = {
            let project = std::path::PathBuf::from(&info.project_path);
            tokio::task::spawn_blocking(move || git_diff(&project))
                .await
                .ok()
                .flatten()
        };
        let (messages, plan) = {
            let data = lock(&self.data);
            (data.messages.clone(), data.plan.clone())
        };
        let text = package(&PackageInput {
            from: &from_label,
            to: &to_label,
            reason: &why,
            messages: &messages,
            plan: &plan,
            summary: summary.as_deref(),
            diff: diff.as_deref(),
        });

        // The old agent process goes: nothing of it keeps running.
        let link = lock(&self.data).agent.clone();
        if let Some(link) = link {
            self.drop_agent(&link).await;
        }
        // A different CLI cannot restore the former CLI's private conversation id.
        self.shared
            .store
            .set_setting(&format!("acp_session:{}", self.id), None)?;
        let given = match &target {
            RunTarget::Henia { provider_id, model } => {
                let model_info = self.shared.stored_model_info(provider_id, model);
                let (provider_id, model) = (provider_id.clone(), model.clone());
                self.update_info(|info| {
                    info.engine = EngineInfo::default();
                    info.provider_id = Some(provider_id);
                    info.model = Some(model);
                    info.context_limit = model_info.as_ref().and_then(|m| m.context_length);
                    info.model_info = model_info;
                    info.context_tokens = 0;
                });
                let from_agent = from_engine.starts_with("agent:");
                lock(&self.data).agent_prompt.clear();
                if from_agent {
                    // The agent's context is gone with it: the package stands in for it.
                    let message = Message {
                        role: Role::User,
                        text: text.clone(),
                        ..blank_message(new_id())
                    };
                    self.append(message)?;
                    text.clone()
                } else {
                    String::new()
                }
            }
            RunTarget::Agent { agent_id, model } => {
                let launch = self
                    .shared
                    .agents
                    .launch(agent_id, &self.shared.custom_agents()?)?;
                let engine = EngineInfo {
                    kind: EngineKind::Agent,
                    agent_id: Some(agent_id.clone()),
                    agent_name: Some(launch.name),
                    prompt: PromptControl::ManagedByAgent,
                    options: Vec::new(),
                    agent_picks_model: true,
                    memory: None,
                    henia_tools: None,
                };
                self.update_info(|info| {
                    info.engine = engine;
                    info.provider_id = None;
                    info.model = None;
                    info.model_info = None;
                    // The new agent reports its own window; the old one's numbers are not it.
                    info.context_limit = None;
                    info.context_tokens = 0;
                });
                let mut data = lock(&self.data);
                data.agent_model = model.clone();
                // A prompt that hit the old agent's limit is in the package already.
                data.agent_prompt.clear();
                data.agent_prompt.push(text.clone());
                text.clone()
            }
            RunTarget::Inherit => unreachable!("refused by target_label"),
        };
        let relay = match reason {
            HandoffReason::Limit | HandoffReason::Auto | HandoffReason::Chain => {
                from_target.map(|target| RelayReturn {
                    target,
                    label: from_label.clone(),
                    engine: from_engine.clone(),
                    // Only a known reset time: the next try of a backoff says nothing about
                    // when the limit is gone.
                    until: wait
                        .as_ref()
                        .filter(|w| w.kind == LimitWaitKind::Reset)
                        .and_then(|w| w.until)
                        .or_else(|| lock(&self.shared.engine_waits).get(&from_engine).copied()),
                })
            }
            HandoffReason::Return => None,
            HandoffReason::Manual | HandoffReason::Role => info.relay.clone(),
        };
        self.update_info(|info| info.relay = relay);
        let schedule_id = lock(&self.data).schedule_id.clone();
        if let Some(schedule_id) = schedule_id {
            crate::schedule::note_switch(
                &self.shared,
                &schedule_id,
                &self.id,
                TaskSwitch {
                    from_label: from_label.clone(),
                    to_label: to_label.clone(),
                    cause: cause.unwrap_or(match reason {
                        HandoffReason::Return => SwitchCause::Return,
                        _ => SwitchCause::Limit,
                    }),
                    at: self.shared.clock.now_ms(),
                },
            );
        }
        self.emit(Event::EngineHandoff {
            handoff: Handoff {
                reason,
                cause,
                from_engine,
                from_label,
                to_engine,
                to_label,
                package: given,
                at: now_ms(),
            },
        });
        drop(connecting);
        if self.is_agent() {
            let session = self.clone();
            tokio::spawn(async move {
                if let Err(error) = session.connect_agent().await {
                    session.update_info(|info| info.last_error = Some(error.clone()));
                    session.emit(Event::Error { message: error });
                }
            });
        }
        // A paused turn goes on at once on the new engine.
        if wait.is_some() {
            {
                let mut data = lock(&self.data);
                data.limit_attempts = 0;
                data.handed_off = true;
            }
            self.resume.notify_one();
        }
        Ok(())
    }

    /// Budget routing: the model for the next request. A step that only follows reads
    /// which all went well goes to the cheap model; the first step after the user, a step
    /// after an edit, a command or an error, and everything when the setting is off, go
    /// to the session's own model.
    pub(super) fn route(&self, model: String) -> String {
        let cheap = crate::engines::settings(&self.shared.store)
            .cheap_model
            .filter(|cheap| *cheap != model);
        let mut data = lock(&self.data);
        data.routed = None;
        let Some(cheap) = cheap else {
            return model;
        };
        // Near a limit with "cheap model": every step but the first of a turn.
        let forced =
            data.budget_cheap && data.messages.last().is_some_and(|m| m.role != Role::User);
        if !forced && !simple_step(&data.messages) {
            return model;
        }
        let provider = data.info.provider_id.clone().unwrap_or_default();
        data.routed = Some((
            cheap.clone(),
            self.shared.stored_model_info(&provider, &cheap),
        ));
        cheap
    }

    /// The last turn called a tool that changes files: Henia's own edit tools, or an
    /// agent's tool whose name says it edits or writes.
    pub(crate) fn last_turn_edited(&self) -> bool {
        let data = lock(&self.data);
        let start = data
            .messages
            .iter()
            .rposition(|m| m.role == Role::User)
            .unwrap_or(0);
        data.messages[start..]
            .iter()
            .flat_map(|m| &m.tool_calls)
            .any(|c| {
                let name = c.name.to_ascii_lowercase();
                ["edit", "write", "patch"].iter().any(|w| name.contains(w))
            })
    }

    /// Sends an event of this session to the clients and its history.
    pub(crate) fn publish(&self, event: Event) {
        self.emit(event);
    }

    /// A rough price of sending `text` now: the request as it stands plus the text, and an
    /// answer as long as this session's answers so far (500 tokens without any). A cache
    /// read is likely when the session's last request was under five minutes ago.
    pub fn cost_estimate(&self, text: &str) -> Result<henia_protocol::CostEstimate, String> {
        let input = self
            .request_estimate()
            .saturating_add(crate::prompt::estimate_tokens(text));
        let records: Vec<henia_protocol::UsageRecord> = self
            .shared
            .store
            .usage()?
            .into_iter()
            .filter(|r| r.session_id == self.id && r.purpose.is_none())
            .collect();
        let output = match records.len() {
            0 => 500,
            n => {
                (records
                    .iter()
                    .map(|r| u64::from(r.output_tokens))
                    .sum::<u64>()
                    / n as u64) as u32
            }
        };
        let now = self.shared.clock.now_ms();
        let cached = records
            .last()
            .filter(|r| r.cached_tokens > 0 && now.saturating_sub(r.at) < 5 * 60_000)
            .map_or(0, |r| r.input_tokens.min(input));
        let info = self.info();
        let usd = match info.engine.kind {
            EngineKind::Henia => {
                crate::usage::cost_with_cache(
                    None,
                    info.model_info.as_ref(),
                    input,
                    cached,
                    0,
                    output,
                )
                .0
            }
            // An agent's plan is not priced per token.
            EngineKind::Agent => None,
        };
        Ok(henia_protocol::CostEstimate {
            input_tokens: input,
            output_tokens: output,
            usd,
            cached_tokens: cached,
        })
    }

    /// Back on the engine the session left, once its limit has reset.
    pub async fn return_to_engine(self: &Arc<Self>) -> Result<(), String> {
        let relay = self
            .info()
            .relay
            .ok_or("This session did not leave another engine.")?;
        match relay.until {
            Some(at) if at <= self.shared.clock.now_ms() => {}
            Some(_) => return Err(format!("The limit of {} has not reset yet.", relay.label)),
            None => {
                return Err(format!(
                    "It is not known when the limit of {} resets.",
                    relay.label
                ))
            }
        }
        lock(&self.shared.engine_waits).remove(&relay.engine);
        self.switch_engine(relay.target, HandoffReason::Return)
            .await
    }

    /// A task run's turn ended with an error that says the engine is unavailable, and its
    /// chain has another engine: the turn pauses to go on there instead of ending.
    pub(super) fn unavailable_wait(
        &self,
        result: &Result<super::TurnEnd, String>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<LimitWait> {
        let Err(message) = result else {
            return None;
        };
        let unavailable = std::mem::take(&mut lock(&self.data).unavailable);
        if !unavailable || cancel.is_cancelled() {
            return None;
        }
        let (engine, _, current) = self.engine_now();
        let now = self.shared.clock.now_ms();
        let has_next = {
            let data = lock(&self.data);
            let mut chain = data.chain.clone()?;
            if let Some(current) = &current {
                chain.fail(current, SwitchCause::Unavailable);
            }
            let waits = lock(&self.shared.engine_waits);
            chain
                .next(current.as_ref(), |e| waits.get(e).is_some_and(|u| *u > now))
                .is_some()
        };
        has_next.then(|| LimitWait {
            kind: LimitWaitKind::Offline,
            engine,
            until: None,
            attempt: 1,
            message: message.clone(),
        })
    }

    /// For a task run with a chain: notes the engine that failed and picks the next one.
    /// `None` without a chain, or when every engine of it failed in this run.
    pub(super) fn chain_next(&self, wait: &LimitWait) -> Option<(RunTarget, SwitchCause)> {
        let cause = match wait.kind {
            LimitWaitKind::Balance => SwitchCause::Balance,
            LimitWaitKind::Offline => SwitchCause::Unavailable,
            LimitWaitKind::Reset | LimitWaitKind::Backoff => SwitchCause::Limit,
        };
        let (_, _, current) = self.engine_now();
        let now = self.shared.clock.now_ms();
        let mut data = lock(&self.data);
        let chain = data.chain.as_mut()?;
        if let Some(current) = &current {
            chain.fail(current, cause);
        }
        let waits = lock(&self.shared.engine_waits);
        let next = chain.next(current.as_ref(), |e| waits.get(e).is_some_and(|u| *u > now))?;
        Some((next, cause))
    }

    /// Goes on on the chain's next engine. One that cannot be used is noted as failed and
    /// the one after it is tried; with none left the turn tries its own engine again and,
    /// failing there, waits as it would without a chain.
    pub(super) fn chain_switch(self: &Arc<Self>, target: RunTarget, cause: SwitchCause) {
        let session = self.clone();
        tokio::spawn(async move {
            let mut target = Some(target);
            while let Some(next) = target.take() {
                match session
                    .switch_engine_for(next.clone(), HandoffReason::Chain, Some(cause))
                    .await
                {
                    Ok(()) => return,
                    Err(error) => {
                        session.emit(Event::Error { message: error });
                        let mut data = lock(&session.data);
                        let Some(chain) = data.chain.as_mut() else {
                            break;
                        };
                        chain.fail(&next, SwitchCause::Unavailable);
                        target = chain.next(None, |_| false);
                    }
                }
            }
            session.resume.notify_one();
        });
    }

    /// Automatic mode: a turn paused at a limit goes on on the next engine of the order
    /// that is not limited itself. Without one, the turn waits as before.
    pub(super) fn relay_on_pause(self: &Arc<Self>, wait: &LimitWait) {
        if wait.kind == LimitWaitKind::Offline {
            return;
        }
        let settings = crate::engines::settings(&self.shared.store);
        let asked = std::mem::take(&mut lock(&self.data).budget_relay);
        if !(settings.relay_auto || asked) || lock(&self.data).limit_attempts > MAX_AUTO_HANDOFFS {
            return;
        }
        let now = self.shared.clock.now_ms();
        let next = settings.relay_order.into_iter().find(|target| {
            let Ok((engine, _)) = self.target_label(target) else {
                return false;
            };
            let limited = lock(&self.shared.engine_waits)
                .get(&engine)
                .is_some_and(|until| *until > now);
            engine != wait.engine && !limited
        });
        let Some(target) = next else {
            return;
        };
        let session = self.clone();
        tokio::spawn(async move {
            if let Err(error) = session.switch_engine(target, HandoffReason::Auto).await {
                session.emit(Event::Error { message: error });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::{ToolCall, ToolResult};

    fn message(role: Role, text: &str) -> Message {
        Message {
            role,
            text: text.into(),
            ..blank_message(new_id())
        }
    }

    #[test]
    fn only_steps_after_good_reads_are_simple() {
        let step = |name: &str, failed: bool| {
            let mut call = message(Role::Assistant, "");
            call.tool_calls = vec![ToolCall {
                id: "c".into(),
                name: name.into(),
                arguments: "{}".into(),
            }];
            let mut result = message(Role::Tool, "out");
            result.tool_call_id = Some("c".into());
            result.is_error = failed;
            vec![message(Role::User, "go"), call, result]
        };
        assert!(simple_step(&step("read_file", false)));
        assert!(!simple_step(&step("read_file", true)), "after an error");
        assert!(!simple_step(&step("shell", false)), "after a command");
        assert!(!simple_step(&step("edit_file", false)), "after an edit");
        assert!(!simple_step(&[message(Role::User, "go")]), "the first step");
        let mut waiting = step("grep", false);
        waiting.pop();
        assert!(!simple_step(&waiting), "a result is missing");
    }

    #[test]
    fn the_package_has_every_section_and_caps_them() {
        let mut call = message(Role::Assistant, "Running the tests.");
        call.tool_calls = vec![
            ToolCall {
                id: "c1".into(),
                name: "shell".into(),
                arguments: r#"{"command":"cargo test"}"#.into(),
            },
            ToolCall {
                id: "c2".into(),
                name: "edit_file".into(),
                arguments: r#"{"path":"src/lib.rs"}"#.into(),
            },
        ];
        let mut result = message(Role::Tool, "");
        result.tool_call_id = Some("c1".into());
        result.tool_result = Some(ToolResult::Text {
            text: "\ntest result: FAILED. 1 failed".into(),
        });
        result.is_error = true;
        let messages = vec![
            message(Role::User, &"Fix the parser. ".repeat(500)),
            call,
            result,
            message(Role::Assistant, "Half done.\n- Should I keep the old API?"),
            message(Role::User, "Keep going"),
        ];
        let plan = vec![PlanItem {
            content: "Fix parse".into(),
            status: PlanStatus::InProgress,
        }];
        let text = package(&PackageInput {
            from: "Claude Code",
            to: "Codex",
            reason: "Claude Code hit a limit",
            messages: &messages,
            plan: &plan,
            summary: None,
            diff: None,
        });
        assert!(text.starts_with("# Handoff from Claude Code to Codex"));
        for section in [
            "## Goal",
            "## Latest request\nKeep going",
            "## Summary of the conversation\n- Running the tests.",
            "## Plan\n- [~] Fix parse",
            "## Changed files\n- src/lib.rs",
            "## Commands run\n- `cargo test` -> failed: test result: FAILED. 1 failed",
            "## Open questions\n- Should I keep the old API?",
        ] {
            assert!(text.contains(section), "missing {section}:\n{text}");
        }
        let goal = text
            .split("## Goal\n")
            .nth(1)
            .unwrap()
            .split("\n\n")
            .next()
            .unwrap();
        assert!(goal.chars().count() <= GOAL_CHARS + 6, "the goal is capped");
        assert!(!text.contains(['\u{2014}', '\u{2013}']));

        // A git diff wins over the list of edited files; a summary over the last answers.
        let text = package(&PackageInput {
            summary: Some("They fixed half of it."),
            diff: Some(" src/lib.rs | 2 +-\n-old\n+new"),
            ..PackageInput {
                from: "a",
                to: "b",
                reason: "r",
                messages: &messages,
                plan: &[],
                summary: None,
                diff: None,
            }
        });
        assert!(text.contains("## Summary of the conversation\nThey fixed half of it."));
        assert!(text.contains("```diff\nsrc/lib.rs | 2 +-"));
        assert!(!text.contains("## Plan"));
    }
}
