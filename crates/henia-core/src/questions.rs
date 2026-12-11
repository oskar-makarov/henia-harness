//! `ask_owner`: questions the agent puts to the owner. Each one is kept in the database
//! until its answer reaches the agent, so it survives a restart of the core.

use henia_protocol::OwnerQuestion;
use rusqlite::{params, OptionalExtension};
use serde_json::json;

use crate::lock;
use crate::store::Store;

pub(crate) const NAME: &str = "ask_owner";

pub(crate) const MAX_QUESTION: usize = 2000;
pub(crate) const MAX_OPTIONS: usize = 6;
pub(crate) const MAX_OPTION: usize = 200;
pub(crate) const MAX_ANSWER: usize = 8000;

/// A row stays while the question is open (`queue_id` is empty) or its answer waits in
/// the session's queue (`queue_id` is that entry).
pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS owner_questions (
    id TEXT PRIMARY KEY, session_id TEXT NOT NULL, call_id TEXT NOT NULL,
    question TEXT NOT NULL, options TEXT NOT NULL, wait INTEGER NOT NULL,
    created_at INTEGER NOT NULL, answer TEXT, queue_id TEXT);
CREATE INDEX IF NOT EXISTS owner_questions_session ON owner_questions (session_id);
";

pub(crate) fn def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: NAME.into(),
        description: "Ask the owner a question that only they can answer (a choice, a missing \
                      fact, a go-ahead). They may be away: they get a notification and answer \
                      from the computer or the phone. wait: true stops until the answer; use it \
                      only when nothing else can be done without it. wait: false records the \
                      question and returns at once: go on with other work, the answer arrives \
                      later as a message quoting the question."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "question": { "type": "string", "description": "One clear question with the context needed to answer it away from the screen" },
                "options": { "type": "array", "items": { "type": "string" }, "maxItems": MAX_OPTIONS, "description": "Suggested answers, if there are natural ones. The owner can always write their own." },
                "wait": { "type": "boolean", "description": "true (default): wait for the answer. false: go on, the answer comes later." }
            },
            "required": ["question"]
        }),
    }
}

/// The message that brings an answer to a session that did not wait for it.
pub(crate) fn answer_message(question: &str, answer: &str) -> String {
    let quoted: Vec<String> = question.lines().map(|line| format!("> {line}")).collect();
    format!("{}\n\n{answer}", quoted.join("\n"))
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

impl Store {
    pub(crate) fn add_question(
        &self,
        session_id: &str,
        question: &OwnerQuestion,
    ) -> Result<(), String> {
        let options = serde_json::to_string(&question.options).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT INTO owner_questions (id, session_id, call_id, question, options, wait, \
                 created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    question.id,
                    session_id,
                    question.call_id,
                    question.question,
                    options,
                    question.wait,
                    question.created_at as i64
                ],
            )
            .map_err(err)?;
        Ok(())
    }

    /// The questions the owner still has to answer, oldest first.
    pub(crate) fn open_questions(&self, session_id: &str) -> Result<Vec<OwnerQuestion>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(
                "SELECT id, call_id, question, options, wait, created_at, answer \
                 FROM owner_questions WHERE session_id = ?1 AND queue_id IS NULL \
                 ORDER BY created_at, rowid",
            )
            .map_err(err)?;
        let rows = statement
            .query_map(params![session_id], |row| {
                Ok(OwnerQuestion {
                    id: row.get(0)?,
                    call_id: row.get(1)?,
                    question: row.get(2)?,
                    options: serde_json::from_str(&row.get::<_, String>(3)?).unwrap_or_default(),
                    wait: row.get(4)?,
                    created_at: row.get::<_, i64>(5)?.max(0) as u64,
                    draft: row.get(6)?,
                })
            })
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// Nothing waits for these any more: the turn that did is gone. `None`: all of them.
    pub(crate) fn questions_stop_waiting(&self, id: Option<&str>) -> Result<(), String> {
        lock(&self.conn)
            .execute(
                "UPDATE owner_questions SET wait = 0 WHERE ?1 IS NULL OR id = ?1",
                params![id],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn delete_question(&self, id: &str) -> Result<(), String> {
        lock(&self.conn)
            .execute("DELETE FROM owner_questions WHERE id = ?1", params![id])
            .map_err(err)?;
        Ok(())
    }

    /// The answer waits in the session's queue: the question is not shown meanwhile.
    pub(crate) fn question_queued(
        &self,
        id: &str,
        answer: &str,
        queue_id: &str,
    ) -> Result<(), String> {
        lock(&self.conn)
            .execute(
                "UPDATE owner_questions SET answer = ?2, queue_id = ?3 WHERE id = ?1",
                params![id, answer, queue_id],
            )
            .map_err(err)?;
        Ok(())
    }

    /// The queued answer reached the conversation.
    pub(crate) fn question_delivered(&self, queue_id: &str) -> Result<(), String> {
        lock(&self.conn)
            .execute(
                "DELETE FROM owner_questions WHERE queue_id = ?1",
                params![queue_id],
            )
            .map_err(err)?;
        Ok(())
    }

    /// The queued answer was dropped: the question is open again. Its id, if it was one.
    pub(crate) fn question_dropped(&self, queue_id: &str) -> Result<Option<String>, String> {
        let conn = lock(&self.conn);
        let id: Option<String> = conn
            .query_row(
                "SELECT id FROM owner_questions WHERE queue_id = ?1",
                params![queue_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)?;
        if let Some(id) = &id {
            conn.execute(
                "UPDATE owner_questions SET queue_id = NULL, wait = 0 WHERE id = ?1",
                params![id],
            )
            .map_err(err)?;
        }
        Ok(id)
    }
}
