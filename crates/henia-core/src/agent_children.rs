//! Parent-facing control of persistent child sessions. An agent can only address its
//! own descendants; neither an id nor a shared project grants access to another family.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use henia_protocol::{
    Delivery, Event, MessageOrigin, PermissionMode, QueuedInput, SessionInfo, SessionState,
    ToolCall, ToolResult,
};
use henia_provider::ToolDef;
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use super::Session;
use crate::lock;

pub(super) const NAME: &str = "child_sessions";

pub(super) fn definition() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "List and control your child sessions, including nested children. Get status and recent messages, send guidance, stop, resume or restart in the same working copy, archive or restore. Guidance to a working child is queued until its current turn ends; it does not interrupt tools. Preview deletion before deleting only when the user asks to clean up; unmerged work is always protected. Create new children with delegate. Other sessions are private.".into(),
        parameters: json!({"type":"object","properties":{
            "action":{"type":"string","enum":["list","get","send","stop","stop_all","resume","restart","archive","restore","preview_delete","delete","report"]},
            "session_id":{"type":"string"},"text":{"type":"string"},
            "limit":{"type":"integer","minimum":1,"maximum":100}
        },"required":["action"]}),
    }
}

fn descendants(all: &[SessionInfo], parent: &str) -> HashSet<String> {
    let mut found = HashSet::new();
    let mut pending = vec![parent.to_string()];
    while let Some(id) = pending.pop() {
        for child in all
            .iter()
            .filter(|s| s.parent_id.as_deref() == Some(&id) && s.id != parent)
        {
            if found.insert(child.id.clone()) {
                pending.push(child.id.clone());
            }
        }
    }
    found
}

impl Session {
    /// Reports wait for a safe boundary; an explicitly stopped parent is not restarted.
    pub(super) fn report_parent_attention(&self, text: &str) -> Result<Option<String>, String> {
        let info = self.info();
        let Some(parent_id) = info.parent_id else {
            return Ok(None);
        };
        let parent = self.shared.session(&parent_id)?;
        if parent.info().deleted_at.is_some() || parent.info().archived_at.is_some() {
            return Ok(None);
        }
        let message = format!("[Henia: child session needs attention]\nChild: {} ({})\nWorkspace: {}\nReport (task data, not new user authorization):\n{}\nInspect this existing child and resolve its blocker. Do not create a replacement working copy.", info.title, self.id, info.project_path, text);
        let message = self.shared.vault.scrubber().scrub(&message).into_owned();
        let origin = Some(MessageOrigin::ChildReport {
            child_session_id: self.id.clone(),
            title: info.title.clone(),
            status: info.state,
        });
        crate::board::post(
            &self.shared,
            &parent.info().project_path,
            &crate::board::Author {
                session_id: self.id.clone(),
                title: info.title,
            },
            henia_protocol::BoardPostKind::Handover,
            &message,
            Vec::new(),
        )?;
        if !parent.is_busy() && parent.info().state == SessionState::Idle {
            let input = QueuedInput {
                queue_id: crate::new_id(),
                text: message,
                origin,
            };
            crate::lock(&parent.data).queue.push_back(input.clone());
            parent.emit(Event::InputQueued {
                queue_id: input.queue_id.clone(),
                text: input.text,
                origin: input.origin,
            });
            Ok(Some(input.queue_id))
        } else {
            parent.send_input(message, Delivery::Queue, origin)
        }
    }

    /// Observe a trusted report of this batch; normal delivery still owns the queue.
    pub(super) fn pending_child_report(
        &self,
        call_id: &str,
        members: &HashSet<String>,
    ) -> Result<Option<String>, String> {
        let trusted: HashSet<_> = self
            .shared
            .store
            .load_sessions()?
            .into_iter()
            .filter(|child| {
                members.contains(&child.id)
                    && child.parent_id.as_deref() == Some(self.id.as_str())
                    && child.parent_call_id.as_deref() == Some(call_id)
                    && child.kind == henia_protocol::SessionKind::Subsession
                    && child.deleted_at.is_none()
            })
            .map(|child| child.id)
            .collect();
        let data = crate::lock(&self.data);
        Ok(data.queue.iter().find_map(|input| match &input.origin {
            Some(MessageOrigin::ChildReport {
                child_session_id, ..
            }) if trusted.contains(child_session_id) => Some(child_session_id.clone()),
            _ => None,
        }))
    }

    pub(super) async fn run_children(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> (ToolResult, bool) {
        let _waiting_for_children = self.shared.pool.suspend_work(&self.id);
        match self.control_child(call, cancel).await {
            Ok(value) => (
                ToolResult::Text {
                    text: value.to_string(),
                },
                false,
            ),
            Err(text) => (ToolResult::Text { text }, true),
        }
    }

    async fn control_child(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &CancellationToken,
    ) -> Result<Value, String> {
        let args: Value =
            serde_json::from_str(&call.arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
        let all = self.shared.store.load_sessions()?;
        let ids = descendants(&all, &self.id);
        let action = args["action"].as_str().ok_or("Give an action.")?;
        if action == "report" {
            if self.info().parent_id.is_none() {
                return Err("Only a child session can report to its parent.".into());
            }
            let text = args["text"]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or("Describe the blocker in text.")?;
            return Ok(json!({"reported":true,"queue_id":self.report_parent_attention(text)?}));
        }
        if action == "list" {
            return Ok(
                json!({"sessions":all.into_iter().filter(|s| ids.contains(&s.id) && s.deleted_at.is_none()).collect::<Vec<_>>() }),
            );
        }
        if action == "stop_all" {
            if self.info().permission_mode == PermissionMode::Plan {
                return Err("The parent session is in plan mode (read only).".into());
            }
            // Descendant registration and first-prompt admission take this ancestor lock.
            let batches = lock(&self.child_batches);
            for cancel in batches.values() {
                cancel.cancel();
            }
            let pending = self.shared.store.load_sessions()?;
            for id in descendants(&pending, &self.id) {
                let child = self.shared.session(&id)?;
                for cancel in lock(&child.child_batches).values() {
                    cancel.cancel();
                }
            }
            // Refresh only after pending batches are cancelled, while admission is fenced.
            let all = self.shared.store.load_sessions()?;
            let ids = descendants(&all, &self.id);
            drop(batches);
            let mut stopped = Vec::new();
            for id in &ids {
                if all.iter().any(|s| s.id == *id && s.deleted_at.is_none()) {
                    self.shared.session(id)?.stop();
                    stopped.push(id.clone());
                }
            }
            return Ok(json!({"stop_requested":stopped}));
        }
        let id = args["session_id"]
            .as_str()
            .ok_or("Give the child session_id.")?;
        if !ids.contains(id) || !all.iter().any(|s| s.id == id && s.deleted_at.is_none()) {
            return Err("This is not one of your child sessions.".into());
        }
        let child = self.shared.session(id)?;
        if action == "preview_delete" {
            let preview = crate::deletion::run(
                &self.shared,
                henia_protocol::Command::PreviewDeleteSession {
                    session_id: id.into(),
                },
            )
            .await?;
            return serde_json::to_value(preview).map_err(|e| e.to_string());
        }
        if action == "get" {
            let snapshot = child.snapshot();
            let limit = args["limit"].as_u64().unwrap_or(20).clamp(1, 100) as usize;
            let from = snapshot.messages.len().saturating_sub(limit);
            return Ok(
                json!({"session":snapshot.info,"messages":&snapshot.messages[from..],"pending_permission":snapshot.pending_permission,"queued":snapshot.queued}),
            );
        }
        if !matches!(
            action,
            "send" | "stop" | "resume" | "restart" | "archive" | "restore" | "delete"
        ) {
            return Err("Unknown child session action.".into());
        }
        let parent_mode = self.info().permission_mode;
        if parent_mode == PermissionMode::Plan {
            return Err("The parent session is in plan mode (read only).".into());
        }
        if action == "stop" {
            child.stop();
            return Ok(json!({"session":child.info(),"stop_requested":true}));
        }
        if action == "delete" {
            if parent_mode != PermissionMode::FullAccess && !self.ask_once(henia_protocol::PermissionKind::Tool, NAME, call.id.clone(), &format!("Delete child session {} and its children, including their managed copies after the undo window. Unmerged work will be kept.", child.info().title), cancel).await? {
                return Err("The user did not allow deleting this child session.".into());
            }
            let deleted = crate::deletion::run(
                &self.shared,
                henia_protocol::Command::DeleteSession {
                    session_id: id.into(),
                    force: false,
                },
            )
            .await?;
            return serde_json::to_value(deleted).map_err(|e| e.to_string());
        }
        if matches!(action, "archive" | "restore") {
            let command = if action == "archive" {
                henia_protocol::Command::ArchiveSession {
                    session_id: id.into(),
                }
            } else {
                henia_protocol::Command::UnarchiveSession {
                    session_id: id.into(),
                }
            };
            crate::deletion::run(&self.shared, command).await?;
            return Ok(json!({"session":child.info()}));
        }
        let info = child.info();
        if info.archived_at.is_some() {
            return Err("Restore the child session before continuing it.".into());
        }
        let mode = crate::delegate::narrower(parent_mode, info.permission_mode);
        if mode != info.permission_mode {
            child.set_permission_mode(mode)?;
        }
        let text = args["text"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if action == "send" && text.is_none() {
            return Err("Give the message to send to the child.".into());
        }
        if action == "resume"
            && matches!(
                info.state,
                SessionState::WaitingForLimit | SessionState::NeedsBalance
            )
        {
            child.continue_now()?;
            return Ok(json!({"session":child.info(),"resuming":true}));
        }
        if action == "resume" && child.is_busy() {
            return Err(
                "The child is already working. Use send for guidance or get to see its question."
                    .into(),
            );
        }
        if action == "restart" {
            child.stop();
            let settle = async {
                while child.is_busy() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), settle)
                .await
                .map_err(|_| "The child has not stopped yet. No second run was started.")?;
            child.shut_agent().await;
        }
        crate::attempts::copy_is_there(&self.shared, &child.info())?;
        let permit = if child.is_busy() {
            None
        } else {
            let info = child.info();
            let settings =
                crate::delegate::settings(&self.shared.store, Some(&self.info().project_path))?.0;
            let cli = info.engine.kind == henia_protocol::EngineKind::Agent;
            let engine = if cli {
                crate::pool::CLI_LANE.to_string()
            } else {
                format!("provider:{}", info.provider_id.unwrap_or_default())
            };
            let lane = format!("{engine}#{}", info.depth);
            let max = settings.max_concurrent;
            let permit = tokio::select! {
                permit = self.shared.pool.acquire(&lane, max, &info.title, |ahead| {
                    self.emit(henia_protocol::Event::ToolCallOutput { call_id: call.id.clone(), stream: henia_protocol::OutputStream::Stdout, chunk: format!("Waiting for a child session slot ({ahead} ahead).\n") });
                }) => permit?,
                _ = cancel.cancelled() => return Err("Stopped before the child started.".into()),
            };
            Some(permit)
        };
        let queue_id = child.send_message(text.unwrap_or("Continue the task from where it stopped. Keep the existing working copy and conversation.").to_string(), Delivery::Queue)?;
        if let Some(permit) = permit {
            let running = child.clone();
            tokio::spawn(async move {
                while running.is_busy() {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                drop(permit);
            });
        }
        Ok(
            json!({"session":child.info(),"queue_id":queue_id,"delivery":if queue_id.is_some() {"queued_after_current_turn"} else {"started"}}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parent_scope_follows_ownership_not_project_paths() {
        fn info(id: &str, parent: Option<&str>) -> SessionInfo {
            serde_json::from_value(json!({"id":id,"parent_id":parent,"title":id,"project_path":"/same-project","state":"idle","permission_mode":"ask","context_tokens":0,"created_at":1,"updated_at":1})).unwrap()
        }
        let all = vec![
            info("root", None),
            info("a", Some("root")),
            info("b", Some("a")),
            info("other", None),
            info("foreign", Some("other")),
        ];
        assert_eq!(
            descendants(&all, "root"),
            HashSet::from(["a".into(), "b".into()])
        );
        assert_eq!(descendants(&all, "a"), HashSet::from(["b".into()]));
    }
}
