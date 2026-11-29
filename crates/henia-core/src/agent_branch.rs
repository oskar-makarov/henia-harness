//! Editing a message, asking again for a reply, and switching between the branches that
//! leaves. Nothing is lost: the conversation from the changed point on is kept as a
//! branch of its own (see `crate::branches`).
//!
//! An external agent keeps its own history, which Henia cannot cut. After a change of
//! branch its session is dropped; the next turn starts a fresh one, and the conversation
//! shown in Henia goes to it as the start of the prompt.

use std::sync::Arc;

use std::path::{Path, PathBuf};

use henia_protocol::{
    Compaction, Delivery, EngineKind, Event, ForkTails, RewindMode, RewindPreview, Role,
};
use tokio_util::sync::CancellationToken;

use super::Session;
use crate::lock;

/// How much of the kept conversation an external agent gets back, at most.
const RECAP_CHARS: usize = 30_000;

impl Session {
    fn ensure_idle(&self) -> Result<(), String> {
        if lock(&self.data).cancel.is_some() {
            return Err("Wait until the turn ends, or stop it, then try again.".into());
        }
        Ok(())
    }

    fn index_of(&self, message_id: &str) -> Result<usize, String> {
        lock(&self.data)
            .messages
            .iter()
            .position(|m| m.id == message_id)
            .ok_or_else(|| "This message is not in the conversation.".to_string())
    }

    /// The compaction, when it covers a message from `index` on: it goes with them.
    fn compaction_from(&self, index: usize) -> Option<Compaction> {
        let data = lock(&self.data);
        let compaction = data.compaction.as_ref()?;
        data.messages[index.min(data.messages.len())..]
            .iter()
            .any(|m| m.id == compaction.upto_message_id)
            .then(|| compaction.clone())
    }

    fn set_compaction(&self, compaction: Option<Compaction>) -> Result<(), String> {
        super::compact::save(&self.shared.store, &self.id, compaction.as_ref())?;
        lock(&self.data).compaction = compaction;
        Ok(())
    }

    fn reload_messages(&self) -> Result<(), String> {
        let messages = self
            .shared
            .store
            .load_session(&self.id)?
            .map(|(_, _, messages)| messages)
            .unwrap_or_default();
        lock(&self.data).messages = messages;
        Ok(())
    }

    /// Drops the external agent's session: it remembers the other branch.
    fn reset_agent(&self) -> Result<(), String> {
        let link = {
            let mut data = lock(&self.data);
            if data.info.engine.kind != EngineKind::Agent {
                return Ok(());
            }
            let mut recap = String::new();
            for message in data.messages.iter().rev() {
                let who = match message.role {
                    Role::User => "User",
                    Role::Assistant => "Assistant",
                    Role::Tool => continue,
                };
                if message.text.trim().is_empty() {
                    continue;
                }
                let entry = format!("{who}: {}\n\n", message.text.trim());
                if recap.len() + entry.len() > RECAP_CHARS {
                    break;
                }
                recap.insert_str(0, &entry);
            }
            data.agent_prompt.clear();
            if !recap.is_empty() {
                data.agent_prompt.push(format!(
                    "The conversation so far, as the user now wants it (it was edited in \
                     Henia; anything else you remember of it no longer holds):\n\n{}",
                    recap.trim_end()
                ));
            }
            data.agent.take()
        };
        self.shared
            .store
            .set_setting(&format!("acp_session:{}", self.id), None)?;
        if let Some(link) = link {
            tokio::spawn(async move { link.conn.shutdown().await });
        }
        Ok(())
    }

    /// Tells the clients to load the session again.
    pub(crate) fn history_changed(&self) {
        let _ = self
            .shared
            .events
            .send((self.id.clone(), Event::HistoryChanged));
    }

    /// Keeps the messages from `index` on as a branch and goes on without them.
    pub(crate) fn branch_off(&self, index: usize) -> Result<(), String> {
        let (anchor, first_id) = {
            let data = lock(&self.data);
            let first = data
                .messages
                .get(index)
                .ok_or("This message is not in the conversation.")?;
            let anchor = index
                .checked_sub(1)
                .map(|i| data.messages[i].id.clone())
                .unwrap_or_default();
            (anchor, first.id.clone())
        };
        let compaction = self.compaction_from(index);
        self.shared
            .store
            .fork(&self.id, &anchor, &first_id, compaction.clone())?;
        if compaction.is_some() {
            self.set_compaction(None)?;
        }
        self.reload_messages()?;
        self.reset_agent()
    }

    /// The user message, with the reply that followed it, becomes a branch; `text` goes in
    /// its place.
    pub fn edit_message(self: &Arc<Self>, message_id: &str, text: String) -> Result<(), String> {
        self.ensure_idle()?;
        let index = self.index_of(message_id)?;
        if lock(&self.data).messages[index].role != Role::User {
            return Err("Only your own messages can be edited.".into());
        }
        if text.trim().is_empty() {
            return Err("The message is empty.".into());
        }
        self.branch_off(index)?;
        self.history_changed();
        self.send_message(text, Delivery::Queue).map(|_| ())
    }

    /// Asks again for the reply `message_id` belongs to (a user message: the reply after
    /// it). The old reply becomes a branch.
    pub fn retry(self: &Arc<Self>, message_id: &str) -> Result<(), String> {
        self.ensure_idle()?;
        let index = self.index_of(message_id)?;
        let start = {
            let data = lock(&self.data);
            let user = data.messages[..=index]
                .iter()
                .rposition(|m| m.role == Role::User)
                .ok_or("There is no message to answer.")?;
            if user + 1 >= data.messages.len() {
                return Err("There is no reply to ask for again.".into());
            }
            let agent = data.info.engine.kind == EngineKind::Agent;
            if !agent && (data.info.provider_id.is_none() || data.info.model.is_none()) {
                return Err("Choose a provider and a model for this session first.".into());
            }
            user + 1
        };
        self.branch_off(start)?;
        self.history_changed();
        let cancel = CancellationToken::new();
        lock(&self.data).cancel = Some(cancel.clone());
        let session = self.clone();
        tokio::spawn(async move { session.run(cancel, None).await });
        Ok(())
    }

    /// Shows branch `index` of the fork after `anchor`.
    pub fn switch_branch(&self, anchor: &str, index: usize) -> Result<(), String> {
        self.ensure_idle()?;
        let start = if anchor.is_empty() {
            0
        } else {
            self.index_of(anchor)? + 1
        };
        let first_id = lock(&self.data).messages.get(start).map(|m| m.id.clone());
        let compaction = self.compaction_from(start);
        let restored = self.shared.store.switch_branch(
            &self.id,
            anchor,
            first_id.as_deref(),
            index,
            compaction.clone(),
        )?;
        if compaction.is_some() || restored.is_some() {
            self.set_compaction(restored)?;
        }
        self.reload_messages()?;
        self.reset_agent()?;
        self.history_changed();
        Ok(())
    }

    /// The user message at `message_id`, its index, and the rollback points from it on.
    fn rewind_target(&self, message_id: &str) -> Result<(usize, Vec<String>, PathBuf), String> {
        let index = self.index_of(message_id)?;
        let data = lock(&self.data);
        if data.messages[index].role != Role::User {
            return Err("Roll back to one of your own messages.".into());
        }
        let points = data.messages[index..]
            .iter()
            .filter(|m| m.role == Role::User)
            .map(|m| m.id.clone())
            .collect();
        Ok((index, points, PathBuf::from(&data.info.project_path)))
    }

    pub fn rewind_preview(&self, message_id: &str) -> Result<RewindPreview, String> {
        let (index, points, project) = self.rewind_target(message_id)?;
        let files =
            self.shared
                .store
                .rewind_preview(&self.shared.data_dir, &self.id, &points, &project)?;
        let messages = (lock(&self.data).messages.len() - index) as u32;
        Ok(RewindPreview {
            message_id: message_id.to_string(),
            files,
            messages,
        })
    }

    /// Rolls back to just before the user message: files, conversation or both. Returns
    /// the files put back and the text of the message.
    pub fn rewind(
        &self,
        message_id: &str,
        mode: RewindMode,
        force: bool,
    ) -> Result<(Vec<String>, String), String> {
        self.ensure_idle()?;
        let (index, points, project) = self.rewind_target(message_id)?;
        let text = lock(&self.data).messages[index].text.clone();
        let files = match mode {
            RewindMode::Conversation => Vec::new(),
            RewindMode::Code | RewindMode::Both => self.shared.store.rewind_files(
                &self.shared.data_dir,
                &self.id,
                &points,
                &project,
                force,
            )?,
        };
        if mode != RewindMode::Code {
            self.branch_off(index)?;
            self.history_changed();
        }
        Ok((files, text))
    }

    fn point_and_project(&self) -> (Option<String>, PathBuf) {
        let data = lock(&self.data);
        (
            crate::checkpoints::current_point(&data.messages),
            PathBuf::from(&data.info.project_path),
        )
    }

    /// Keeps the file as it is before the agent changes it. `known`: its earlier content
    /// as the agent reported it, when the agent wrote the file itself.
    pub(crate) fn checkpoint_before(&self, path: &str, known: Option<Option<&str>>) {
        let (Some(point), project) = self.point_and_project() else {
            return;
        };
        let full = crate::tools::resolve(&project, path).0;
        if let Err(error) = self.shared.store.checkpoint_before(
            &self.shared.data_dir,
            &self.id,
            &point,
            &project,
            &full,
            known,
        ) {
            eprintln!("henia-core: cannot keep a rollback point: {error}");
        }
    }

    pub(crate) fn checkpoint_after(&self, path: &str) {
        let (Some(point), project) = self.point_and_project() else {
            return;
        };
        let full = crate::tools::resolve(Path::new(&project), path).0;
        let _ = self
            .shared
            .store
            .checkpoint_after(&self.id, &point, &project, &full);
    }

    /// Every branch, for export.
    pub fn branches(&self) -> Result<Vec<ForkTails>, String> {
        let messages = lock(&self.data).messages.clone();
        self.shared.store.fork_tails(&self.id, &messages)
    }
}
