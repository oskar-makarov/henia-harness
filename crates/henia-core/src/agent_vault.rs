//! Secrets in a session: the question before their first use, putting their values in
//! when a tool runs, and scrubbing them from everything the session sends or keeps.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;

use henia_protocol::{
    Event, Message, OutputStream, PermissionDecision, PermissionKind, PermissionRequest,
    SecretInfo, SecretUse, ToolCall, ToolResult,
};
use serde_json::Value;

use super::{parse_arguments, Session, STOPPED};
use crate::{lock, new_id, now_ms, vault};

/// Tools that put secret values in. Elsewhere a reference is refused: a value written into
/// a file would also land in the rollback points of the edit.
const REVEALING: &[&str] = &["shell", crate::web::FETCH];

#[derive(Default)]
pub(super) struct State {
    /// Secrets the user allowed for the rest of the session, by id.
    allowed: HashSet<String>,
    /// The end of each stream that may be the start of a secret, held until more comes.
    held: HashMap<String, (Held, String)>,
}

#[derive(Clone)]
enum Held {
    Output(String, OutputStream),
    Text(String),
    Reasoning(String),
}

impl Held {
    fn key(&self) -> String {
        match self {
            Held::Output(call, stream) => format!("o:{call}:{stream:?}"),
            Held::Text(message) => format!("t:{message}"),
            Held::Reasoning(message) => format!("r:{message}"),
        }
    }

    fn event(self, text: String) -> Event {
        match self {
            Held::Output(call_id, stream) => Event::ToolCallOutput {
                call_id,
                stream,
                chunk: text,
            },
            Held::Text(message_id) => Event::TextDelta {
                message_id,
                text,
                offset: None,
            },
            Held::Reasoning(message_id) => Event::ReasoningDelta {
                message_id,
                text,
                offset: None,
            },
        }
    }
}

/// How a shell command refers to the value it gets in an environment variable.
fn env_reference(name: &str) -> String {
    if cfg!(windows) {
        format!("${{env:HENIA_SECRET_{name}}}")
    } else {
        format!("${{HENIA_SECRET_{name}}}")
    }
}

impl Session {
    /// The events to send for `event`: stream chunks without any secret, held back while
    /// they could be the start of one, and every other event scrubbed.
    pub(super) fn scrub_event(&self, event: Event) -> Vec<Event> {
        let scrubber = self.shared.vault.scrubber();
        let mut state = lock(&self.vault);
        if scrubber.is_empty() && state.held.is_empty() {
            return vec![event];
        }
        let streamed = match event {
            Event::ToolCallOutput {
                call_id,
                stream,
                chunk,
            } => Ok((Held::Output(call_id, stream), chunk)),
            Event::TextDelta {
                message_id, text, ..
            } => Ok((Held::Text(message_id), text)),
            Event::ReasoningDelta {
                message_id, text, ..
            } => Ok((Held::Reasoning(message_id), text)),
            other => Err(other),
        };
        match streamed {
            Ok((held, chunk)) => {
                let entry = state
                    .held
                    .entry(held.key())
                    .or_insert_with(|| (held.clone(), String::new()));
                let shown = scrubber.stream(&mut entry.1, &chunk);
                if entry.1.is_empty() {
                    state.held.remove(&held.key());
                }
                if shown.is_empty() {
                    Vec::new()
                } else {
                    vec![held.event(shown)]
                }
            }
            Err(other) => {
                // Text ends with the next event of another kind; a tool's output with its
                // result, so that other events in between do not cut a secret in two.
                let finished = match &other {
                    Event::ToolCallFinished { call_id, .. } => Some(format!("o:{call_id}:")),
                    _ => None,
                };
                let keys: Vec<String> = state
                    .held
                    .keys()
                    .filter(|k| {
                        !k.starts_with("o:") || finished.as_ref().is_some_and(|f| k.starts_with(f))
                    })
                    .cloned()
                    .collect();
                let mut out = Vec::new();
                for key in keys {
                    if let Some((held, mut pending)) = state.held.remove(&key) {
                        let rest = scrubber.flush(&mut pending);
                        if !rest.is_empty() {
                            out.push(held.event(rest));
                        }
                    }
                }
                out.push(scrubber.scrub_json(&other).unwrap_or(other));
                out
            }
        }
    }

    pub(super) fn scrub_message(&self, message: Message) -> Message {
        self.shared
            .vault
            .scrubber()
            .scrub_json(&message)
            .unwrap_or(message)
    }

    pub(super) fn scrub_result(&self, result: ToolResult) -> ToolResult {
        self.shared
            .vault
            .scrubber()
            .scrub_json(&result)
            .unwrap_or(result)
    }

    /// The secrets a call refers to, after the user allowed them where needed. `Err` is
    /// the reason the call does not run.
    pub(super) async fn secret_gate(&self, call: &ToolCall) -> Result<Vec<SecretInfo>, String> {
        let args = parse_arguments(&call.arguments).unwrap_or(Value::Null);
        let mut names = vault::references(&call.arguments);
        if call.name == "shell" {
            for name in args["secrets"].as_array().into_iter().flatten() {
                if let Some(name) = name.as_str().map(str::trim) {
                    if !names.iter().any(|n| n == name) {
                        names.push(name.to_string());
                    }
                }
            }
        }
        if names.is_empty() {
            return Ok(Vec::new());
        }
        let mcp = call.name.starts_with("mcp__");
        if !mcp && !REVEALING.contains(&call.name.as_str()) {
            return Err(format!(
                "`{}` cannot use secrets. They work in shell commands, web_fetch and MCP tools.",
                call.name
            ));
        }
        let project = self.info().project_path;
        let visible = vault::visible(&self.shared.store, Path::new(&project));
        let mut used: Vec<SecretInfo> = Vec::new();
        let mut missing: Vec<String> = Vec::new();
        for name in &names {
            match visible.iter().find(|s| &s.name == name) {
                Some(info) => used.push(info.clone()),
                None => missing.push(name.clone()),
            }
        }
        if !missing.is_empty() {
            return Err(format!(
                "There is no secret named {} for this session. Call {} to see the names you can use.",
                missing.join(", "),
                vault::LIST
            ));
        }
        if let Some(info) = used
            .iter()
            .find(|i| vault::read_value(&self.shared.secrets, i).is_none())
        {
            return Err(format!(
                "The value of {} is missing. Ask the user to set it again in Settings, Secrets.",
                info.name
            ));
        }
        let command = (call.name == "shell")
            .then(|| args["command"].as_str())
            .flatten();
        let hosts: Vec<String> = if call.name == crate::web::FETCH {
            args["url"]
                .as_str()
                .and_then(vault::url_host)
                .into_iter()
                .collect()
        } else {
            Vec::new()
        };
        let outside = used
            .iter()
            .any(|info| !vault::in_scope(info, command, &hosts));
        let new = {
            let state = lock(&self.vault);
            used.iter().any(|info| !state.allowed.contains(&info.id))
        };
        if outside || new {
            let shown = match command {
                Some(command) => command.to_string(),
                None => {
                    let text = format!("{} {}", call.name, call.arguments);
                    if text.chars().count() > 300 {
                        text.chars().take(300).collect::<String>() + "..."
                    } else {
                        text
                    }
                }
            };
            let request = PermissionRequest {
                request_id: new_id(),
                call_id: call.id.clone(),
                tool: call.name.clone(),
                kind: PermissionKind::Secret,
                command: Some(shown),
                path: None,
                paths: Vec::new(),
                paths_incomplete: false,
                can_always: !outside,
                title: None,
                scope: None,
                secret: Some(SecretUse {
                    names: used.iter().map(|i| i.name.clone()).collect(),
                    outside_scope: outside,
                }),
            };
            match self.ask_user(request).await {
                Some(PermissionDecision::AllowOnce) | Some(PermissionDecision::Modify { .. }) => {}
                Some(PermissionDecision::AllowAlways { .. }) => {
                    if !outside {
                        let mut state = lock(&self.vault);
                        state.allowed.extend(used.iter().map(|i| i.id.clone()));
                    }
                }
                None => return Err(STOPPED.into()),
                Some(PermissionDecision::Deny) => {
                    return Err(format!(
                        "The user did not allow {} in this call.",
                        names.join(", ")
                    ))
                }
            }
        }
        let ids: Vec<String> = used.iter().map(|i| i.id.clone()).collect();
        vault::touch(&self.shared.store, &ids, now_ms());
        // A file may have changed since the vault was read: what goes in is what is scrubbed.
        self.shared
            .vault
            .reload(&self.shared.store, &self.shared.secrets);
        Ok(used)
    }

    pub(super) fn secret_values(&self, used: &[SecretInfo]) -> HashMap<String, String> {
        used.iter()
            .filter_map(|info| {
                Some((
                    info.name.clone(),
                    vault::read_value(&self.shared.secrets, info)?,
                ))
            })
            .collect()
    }

    /// Puts the values in the arguments a tool runs with. A shell command gets them in
    /// environment variables, so they stay out of its command line; these are returned.
    pub(super) fn reveal_args(
        &self,
        tool: &str,
        args: &mut Value,
        used: &[SecretInfo],
    ) -> Vec<(String, String)> {
        if used.is_empty() {
            return Vec::new();
        }
        let values = self.secret_values(used);
        let mut env = Vec::new();
        if tool == "shell" {
            if let Some(command) = args["command"].as_str() {
                let referenced = vault::references(command);
                let command = vault::substitute(command, |name| {
                    values.contains_key(name).then(|| env_reference(name))
                });
                args["command"] = Value::String(command);
                for name in referenced {
                    if let Some(value) = values.get(&name) {
                        env.push((format!("HENIA_SECRET_{name}"), value.clone()));
                    }
                }
            }
            for name in args["secrets"].as_array().into_iter().flatten() {
                if let Some(value) = name.as_str().and_then(|n| values.get(n.trim())) {
                    env.push((
                        name.as_str().unwrap_or_default().trim().to_string(),
                        value.clone(),
                    ));
                }
            }
        } else {
            vault::substitute_value(args, &|name| values.get(name).cloned());
        }
        env
    }

    /// `list_secrets`.
    pub(super) fn run_list_secrets(&self) -> (ToolResult, bool) {
        let project = self.info().project_path;
        let visible = vault::visible(&self.shared.store, Path::new(&project));
        (
            ToolResult::Text {
                text: vault::describe(&visible),
            },
            false,
        )
    }
}

/// A shared handle for tools that need the scrubber while they run.
pub(super) fn scrubber(session: &Arc<Session>) -> Arc<vault::Scrubber> {
    session.shared.vault.scrubber()
}
