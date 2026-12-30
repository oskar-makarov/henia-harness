//! SQLite storage: sessions, messages, the event log, providers, permission rules, settings.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Display;
use std::path::Path;
use std::sync::Mutex;

use henia_protocol::{
    Event, Message, PlanItem, ProviderKind, ProviderRole, QueuedInput, SessionInfo, TimedEvent,
    UsageRecord,
};
use henia_provider::NativeTurn;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{lock, now_ms};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL, info TEXT NOT NULL, plan TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS messages (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS messages_session ON messages (session_id, seq);
CREATE TABLE IF NOT EXISTS events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, ts INTEGER NOT NULL, body TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS events_session ON events (session_id, seq);
CREATE TABLE IF NOT EXISTS providers (id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS permission_rules (
    project_path TEXT NOT NULL, prefix TEXT NOT NULL, PRIMARY KEY (project_path, prefix));
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS review_drafts (session_id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS native_turns (
    session_id TEXT NOT NULL, message_id TEXT NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY (session_id, message_id));
CREATE TABLE IF NOT EXISTS usage (seq INTEGER PRIMARY KEY AUTOINCREMENT, body TEXT NOT NULL);
";

/// A provider as stored. The API key is kept separately, see `data::Secrets`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderRecord {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    #[serde(default)]
    pub role: ProviderRole,
}

/// Info, plan and messages of a stored session.
pub type StoredSession = (SessionInfo, Vec<PlanItem>, Vec<Message>);

pub struct Store {
    pub(crate) conn: Mutex<Connection>,
    /// Sessions purged in this run: a late write from a turn that was stopping must not
    /// bring them back.
    purged: Mutex<HashSet<String>>,
}

fn err(e: impl Display) -> String {
    format!("Storage error: {e}")
}

fn message_seq(conn: &Connection, session_id: &str, id: &str) -> Result<Option<i64>, String> {
    conn.query_row(
        "SELECT seq FROM messages WHERE session_id = ?1 AND id = ?2",
        params![session_id, id],
        |r| r.get(0),
    )
    .optional()
    .map_err(err)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(err)?;
        conn.execute_batch(SCHEMA).map_err(err)?;
        crate::search::create(&conn).map_err(err)?;
        conn.execute_batch(crate::branches::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::groups::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::questions::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::push::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::checkpoints::SCHEMA)
            .map_err(err)?;
        conn.execute_batch(crate::promises::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::targets::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::evidence::SCHEMA).map_err(err)?;
        conn.execute_batch(crate::second_opinion::SCHEMA)
            .map_err(err)?;
        // A session an older Henia deleted leaves its evidence behind.
        for table in ["evidence", "reviews"] {
            conn.execute(
                &format!("DELETE FROM {table} WHERE session_id NOT IN (SELECT id FROM sessions)"),
                [],
            )
            .map_err(err)?;
        }
        Ok(Self {
            conn: Mutex::new(conn),
            purged: Mutex::default(),
        })
    }

    pub fn review_draft(&self, session_id: &str) -> Result<henia_protocol::ReviewDraft, String> {
        let body: Option<String> = lock(&self.conn)
            .query_row(
                "SELECT body FROM review_drafts WHERE session_id = ?1",
                params![session_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(err)?;
        body.map(|s| serde_json::from_str(&s).map_err(err))
            .unwrap_or_else(|| Ok(Default::default()))
    }

    pub fn save_review_draft(
        &self,
        session_id: &str,
        draft: &henia_protocol::ReviewDraft,
    ) -> Result<(), String> {
        let body = serde_json::to_string(draft).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT OR REPLACE INTO review_drafts (session_id, body) VALUES (?1, ?2)",
                params![session_id, body],
            )
            .map_err(err)?;
        Ok(())
    }

    pub(crate) fn is_purged(&self, session_id: &str) -> bool {
        lock(&self.purged).contains(session_id)
    }

    pub fn save_session(&self, info: &SessionInfo, plan: &[PlanItem]) -> Result<(), String> {
        if self.is_purged(&info.id) {
            return Ok(());
        }
        let info_json = serde_json::to_string(info).map_err(err)?;
        let plan_json = serde_json::to_string(plan).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT OR REPLACE INTO sessions (id, updated_at, info, plan) VALUES (?1, ?2, ?3, ?4)",
                params![info.id, info.updated_at as i64, info_json, plan_json],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Most recently updated first.
    pub fn load_sessions(&self) -> Result<Vec<SessionInfo>, String> {
        let rows = self.column(
            "SELECT info FROM sessions ORDER BY updated_at DESC",
            params![],
        )?;
        Ok(rows
            .iter()
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect())
    }

    pub fn load_session(&self, id: &str) -> Result<Option<StoredSession>, String> {
        let row: Option<(String, String)> = lock(&self.conn)
            .query_row(
                "SELECT info, plan FROM sessions WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(err)?;
        let Some((info, plan)) = row else {
            return Ok(None);
        };
        let info = serde_json::from_str(&info).map_err(err)?;
        let plan = serde_json::from_str(&plan).unwrap_or_default();
        let messages = self
            .column(
                "SELECT body FROM messages WHERE session_id = ?1 ORDER BY seq",
                params![id],
            )?
            .iter()
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect();
        Ok(Some((info, plan, messages)))
    }

    pub fn append_message(&self, session_id: &str, message: &Message) -> Result<(), String> {
        if self.is_purged(session_id) {
            return Ok(());
        }
        let body = serde_json::to_string(message).map_err(err)?;
        let conn = lock(&self.conn);
        conn.execute(
            "INSERT INTO messages (session_id, id, body) VALUES (?1, ?2, ?3)",
            params![session_id, message.id, body],
        )
        .map_err(err)?;
        let seq = conn.last_insert_rowid();
        crate::search::index(&conn, seq, session_id, message, crate::search::now()).map_err(err)?;
        Ok(())
    }

    pub fn update_message(&self, session_id: &str, message: &Message) -> Result<(), String> {
        if self.is_purged(session_id) {
            return Ok(());
        }
        let body = serde_json::to_string(message).map_err(err)?;
        let conn = lock(&self.conn);
        conn.execute(
            "UPDATE messages SET body = ?3 WHERE session_id = ?1 AND id = ?2",
            params![session_id, message.id, body],
        )
        .map_err(err)?;
        if let Some(seq) = message_seq(&conn, session_id, &message.id)? {
            crate::search::index(&conn, seq, session_id, message, crate::search::now())
                .map_err(err)?;
        }
        Ok(())
    }

    /// The answers of the session as a native API sent them, by message id.
    pub fn native_turns(&self, session_id: &str) -> Result<HashMap<String, NativeTurn>, String> {
        let conn = lock(&self.conn);
        let mut query = conn
            .prepare("SELECT message_id, body FROM native_turns WHERE session_id = ?1")
            .map_err(err)?;
        let rows = query
            .query_map(params![session_id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?;
        Ok(rows
            .filter_map(|row| {
                let (id, body) = row.ok()?;
                Some((id, serde_json::from_str(&body).ok()?))
            })
            .collect())
    }

    pub fn save_native_turn(
        &self,
        session_id: &str,
        message_id: &str,
        turn: &NativeTurn,
    ) -> Result<(), String> {
        if self.is_purged(session_id) {
            return Ok(());
        }
        let body = serde_json::to_string(turn).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT OR REPLACE INTO native_turns (session_id, message_id, body) VALUES (?1, ?2, ?3)",
                params![session_id, message_id, body],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn clear_native_turns(&self, session_id: &str) -> Result<(), String> {
        lock(&self.conn)
            .execute(
                "DELETE FROM native_turns WHERE session_id = ?1",
                params![session_id],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn delete_message(&self, session_id: &str, id: &str) -> Result<(), String> {
        let conn = lock(&self.conn);
        if let Some(seq) = message_seq(&conn, session_id, id)? {
            crate::search::unindex(&conn, seq).map_err(err)?;
        }
        conn.execute(
            "DELETE FROM messages WHERE session_id = ?1 AND id = ?2",
            params![session_id, id],
        )
        .map_err(err)?;
        Ok(())
    }

    pub fn append_event(&self, session_id: &str, event: &Event) -> Result<(), String> {
        if self.is_purged(session_id) {
            return Ok(());
        }
        let body = serde_json::to_string(event).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT INTO events (session_id, ts, body) VALUES (?1, ?2, ?3)",
                params![session_id, now_ms() as i64, body],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Restore pending input, including its core-assigned source, after a restart.
    pub fn load_queued(&self, session_id: &str) -> Result<VecDeque<QueuedInput>, String> {
        let mut queue = VecDeque::new();
        let mut completed = HashSet::new();
        // Only the input events: a long session holds far more than its queue needs.
        for entry in self.events_where(session_id, "AND body GLOB '{\"type\":\"Input*'")? {
            match entry.event {
                Event::InputQueued {
                    queue_id,
                    text,
                    origin,
                } => {
                    if !completed.contains(&queue_id)
                        && !queue.iter().any(|q: &QueuedInput| q.queue_id == queue_id)
                    {
                        queue.push_back(QueuedInput {
                            queue_id,
                            text,
                            origin,
                        });
                    }
                }
                Event::InputDelivered {
                    queue_id: Some(id), ..
                }
                | Event::InputCancelled { queue_id: id } => {
                    queue.retain(|q| q.queue_id != id);
                    completed.insert(id);
                }
                _ => {}
            }
        }
        Ok(queue)
    }

    /// Stored events of a session in order, with their time.
    pub fn load_events(&self, session_id: &str) -> Result<Vec<TimedEvent>, String> {
        self.events_where(session_id, "")
    }

    fn events_where(&self, session_id: &str, filter: &str) -> Result<Vec<TimedEvent>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(&format!(
                "SELECT ts, body FROM events WHERE session_id = ?1 {filter} ORDER BY seq"
            ))
            .map_err(err)?;
        let rows = statement
            .query_map(params![session_id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?;
        let mut events = Vec::new();
        for row in rows {
            let (at, body) = row.map_err(err)?;
            // Events written by an older core may not parse any more: skip them.
            if let Ok(event) = serde_json::from_str(&body) {
                events.push(TimedEvent {
                    at: at.max(0) as u64,
                    event,
                });
            }
        }
        Ok(events)
    }

    /// Removes everything stored for the session. Later writes for it are dropped.
    pub fn purge_session(&self, session_id: &str) -> Result<(), String> {
        lock(&self.purged).insert(session_id.to_string());
        let mut conn = lock(&self.conn);
        let tx = conn.transaction().map_err(err)?;
        tx.execute(
            "DELETE FROM search WHERE rowid IN (SELECT seq FROM messages WHERE session_id = ?1)",
            params![session_id],
        )
        .map_err(err)?;
        for table in [
            "messages",
            "native_turns",
            "events",
            "forks",
            "checkpoints",
            "owner_questions",
            "evidence",
            "reviews",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE session_id = ?1"),
                params![session_id],
            )
            .map_err(err)?;
        }
        tx.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])
            .map_err(err)?;
        tx.execute(
            "DELETE FROM review_drafts WHERE session_id = ?1",
            params![session_id],
        )
        .map_err(err)?;
        // Settings kept per session are named `<what>:<session id>`.
        tx.execute(
            "DELETE FROM settings WHERE substr(key, -length(?1) - 1) = ':' || ?1",
            params![session_id],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }

    /// Usage of these sessions stays in the totals without naming them.
    pub fn unlink_usage(&self, session_ids: &HashSet<String>) -> Result<(), String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare("SELECT seq, body FROM usage ORDER BY seq")
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(err)?;
        let (seqs, records): (Vec<i64>, Vec<UsageRecord>) = rows
            .into_iter()
            .filter_map(|(seq, body)| Some((seq, serde_json::from_str(&body).ok()?)))
            .unzip();
        // Without the session they can no longer be put right later.
        for (seq, mut record) in seqs.into_iter().zip(crate::usage::repaired(records)) {
            if !session_ids.contains(&record.session_id) {
                continue;
            }
            record.session_id = String::new();
            record.conversation = None;
            record.conversation_usd = None;
            let body = serde_json::to_string(&record).map_err(err)?;
            conn.execute(
                "UPDATE usage SET body = ?2 WHERE seq = ?1",
                params![seq, body],
            )
            .map_err(err)?;
        }
        Ok(())
    }

    pub fn providers(&self) -> Result<Vec<ProviderRecord>, String> {
        let rows = self.column("SELECT body FROM providers ORDER BY rowid", params![])?;
        Ok(rows
            .iter()
            .filter_map(|json| serde_json::from_str(json).ok())
            .collect())
    }

    pub fn save_provider(&self, provider: &ProviderRecord) -> Result<(), String> {
        let body = serde_json::to_string(provider).map_err(err)?;
        lock(&self.conn)
            .execute(
                "INSERT INTO providers (id, body) VALUES (?1, ?2)
                 ON CONFLICT (id) DO UPDATE SET body = excluded.body",
                params![provider.id, body],
            )
            .map_err(err)?;
        Ok(())
    }

    /// Command prefixes that run without asking in this project. An isolated copy has the
    /// rules of the project it was made from.
    pub fn rules(&self, project_path: &str) -> Result<Vec<String>, String> {
        let project_path =
            crate::workspace::origin_of(project_path).unwrap_or_else(|| project_path.to_string());
        self.column(
            "SELECT prefix FROM permission_rules WHERE project_path = ?1",
            params![project_path],
        )
    }

    /// Every rule as `(project_path, rule)`, sorted.
    pub fn all_rules(&self) -> Result<Vec<(String, String)>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(
                "SELECT project_path, prefix FROM permission_rules ORDER BY project_path, prefix",
            )
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// Whether a rule was there to delete.
    pub fn delete_rule(&self, project_path: &str, prefix: &str) -> Result<bool, String> {
        let deleted = lock(&self.conn)
            .execute(
                "DELETE FROM permission_rules WHERE project_path = ?1 AND prefix = ?2",
                params![project_path, prefix],
            )
            .map_err(err)?;
        Ok(deleted > 0)
    }

    pub fn add_rule(&self, project_path: &str, prefix: &str) -> Result<(), String> {
        let project_path =
            crate::workspace::origin_of(project_path).unwrap_or_else(|| project_path.to_string());
        lock(&self.conn)
            .execute(
                "INSERT OR IGNORE INTO permission_rules (project_path, prefix) VALUES (?1, ?2)",
                params![project_path, prefix],
            )
            .map_err(err)?;
        Ok(())
    }

    pub fn add_usage(&self, record: &UsageRecord) -> Result<(), String> {
        let body = serde_json::to_string(record).map_err(err)?;
        lock(&self.conn)
            .execute("INSERT INTO usage (body) VALUES (?1)", params![body])
            .map_err(err)?;
        Ok(())
    }

    /// Every usage record, oldest first.
    pub fn usage(&self) -> Result<Vec<UsageRecord>, String> {
        let rows = self.column("SELECT body FROM usage ORDER BY seq", params![])?;
        Ok(crate::usage::repaired(
            rows.iter()
                .filter_map(|json| serde_json::from_str(json).ok())
                .collect(),
        ))
    }

    /// The session and time of each finished turn, from `from` up to before `to`, in ms.
    pub fn turns(&self, from: u64, to: u64) -> Result<Vec<(String, u64)>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare(
                "SELECT session_id, ts FROM events WHERE ts >= ?1 AND ts < ?2 \
                 AND body LIKE '{\"type\":\"TurnFinished\"%'",
            )
            .map_err(err)?;
        let rows = statement
            .query_map(params![from as i64, to as i64], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
            })
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// A setting stored as JSON. A value that no longer parses counts as missing.
    pub fn json_setting<T: serde::de::DeserializeOwned>(
        &self,
        key: &str,
    ) -> Result<Option<T>, String> {
        Ok(self
            .setting(key)?
            .and_then(|json| serde_json::from_str(&json).ok()))
    }

    pub fn set_json_setting<T: Serialize>(&self, key: &str, value: &T) -> Result<(), String> {
        let json = serde_json::to_string(value).map_err(err)?;
        self.set_setting(key, Some(&json))
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, String> {
        lock(&self.conn)
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(err)
    }

    /// `None` removes the setting.
    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<(), String> {
        let conn = lock(&self.conn);
        match value {
            Some(value) => conn.execute(
                "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
                params![key, value],
            ),
            None => conn.execute("DELETE FROM settings WHERE key = ?1", params![key]),
        }
        .map_err(err)?;
        Ok(())
    }

    /// The first column of every row as text.
    fn column(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<String>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn.prepare(sql).map_err(err)?;
        let rows = statement
            .query_map(params, |row| row.get::<_, String>(0))
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }
}

#[cfg(test)]
mod review_tests {
    use super::*;
    use henia_protocol::{ReviewComment, ReviewDraft};

    #[test]
    fn review_draft_accumulates_and_replays_after_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("review.db");
        let mut draft = ReviewDraft::default();
        for id in ["first", "second"] {
            draft.comments.push(ReviewComment {
                id: id.into(),
                frame_path: format!("{id}.png"),
                url: "http://localhost".into(),
                title: "Home".into(),
                width: 800,
                height: 600,
                selector: None,
                rect: None,
                x: 4.0,
                y: 8.0,
                comment: id.into(),
                resolved: false,
                submitted: false,
            });
        }
        draft.comments[0].submitted = true;
        draft.comments[0].resolved = true;
        let store = Store::open(&path).unwrap();
        store.save_review_draft("session-1", &draft).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let mut loaded = store.review_draft("session-1").unwrap();
        let listed = crate::review::feedback(
            &store,
            "session-1",
            &serde_json::json!({"action":"list"}),
            true,
        )
        .unwrap();
        let listed: ReviewDraft = serde_json::from_str(&listed).unwrap();
        assert_eq!(listed.comments.len(), 1);
        assert_eq!(listed.comments[0].id, "first");
        let resolve =
            serde_json::json!({"action":"resolve", "comment_id":"first", "resolved":false});
        assert!(crate::review::feedback(&store, "session-1", &resolve, true).is_err());
        assert!(crate::review::feedback(&store, "session-2", &resolve, false).is_err());
        assert!(crate::review::feedback(
            &store,
            "session-1",
            &serde_json::json!({"action":"resolve", "comment_id":"second"}),
            false
        )
        .is_err());
        crate::review::feedback(&store, "session-1", &resolve, false).unwrap();
        assert!(!store.review_draft("session-1").unwrap().comments[0].resolved);
        assert_eq!(loaded.comments.len(), 2);
        assert_eq!(loaded.comments[1].frame_path, "second.png");
        assert!(loaded.comments[0].submitted && loaded.comments[0].resolved);
        assert!(!loaded.comments[1].submitted);
        loaded.comments.push(ReviewComment {
            id: "third".into(),
            frame_path: "third.png".into(),
            url: "http://localhost".into(),
            title: "Home".into(),
            width: 800,
            height: 600,
            selector: None,
            rect: None,
            x: 4.0,
            y: 8.0,
            comment: "third".into(),
            resolved: false,
            submitted: false,
        });
        let batch = crate::review::compose_message(&loaded).unwrap();
        assert!(!batch.contains("first"));
        assert!(batch.contains("review:second"));
        assert!(batch.contains("review:third"));
    }
}
