//! Branches of a conversation, as stored.
//!
//! The branch shown now lives in the `messages` and `events` tables as before, so
//! everything that reads a session reads only it. The other branches of a fork are kept
//! whole in `forks`, keyed by the message the fork follows (the anchor). Switching moves
//! the shown branch into `forks` and the chosen one back into the tables. A fork inside a
//! kept branch stays keyed by its own anchor and comes back with it.

use henia_protocol::{Compaction, Event, Fork, ForkTails, Message, TimedEvent};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::lock;
use crate::store::Store;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS forks (
    session_id TEXT NOT NULL, anchor TEXT NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY (session_id, anchor));
";

/// A branch that is not shown: its messages and the events that drew them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Tail {
    pub messages: Vec<Message>,
    pub events: Vec<TimedEvent>,
    /// The summary that stood in for older history while this branch was shown, when it
    /// covered messages of this branch.
    #[serde(default)]
    pub compaction: Option<Compaction>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Record {
    active: usize,
    /// `None` at `active`: that branch is in the tables.
    tails: Vec<Option<Tail>>,
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

fn load(conn: &Connection, session_id: &str, anchor: &str) -> Result<Option<Record>, String> {
    let body: Option<String> = conn
        .query_row(
            "SELECT body FROM forks WHERE session_id = ?1 AND anchor = ?2",
            params![session_id, anchor],
            |r| r.get(0),
        )
        .optional()
        .map_err(err)?;
    Ok(body.and_then(|b| serde_json::from_str(&b).ok()))
}

fn save(conn: &Connection, session_id: &str, anchor: &str, record: &Record) -> Result<(), String> {
    let body = serde_json::to_string(record).map_err(err)?;
    conn.execute(
        "INSERT OR REPLACE INTO forks (session_id, anchor, body) VALUES (?1, ?2, ?3)",
        params![session_id, anchor, body],
    )
    .map_err(err)?;
    Ok(())
}

/// Does this event belong to the message with this id?
fn mentions(event: &Event, id: &str) -> bool {
    match event {
        Event::InputDelivered { message, .. } => message.id == id,
        Event::MessageStarted { message_id }
        | Event::TextDelta { message_id, .. }
        | Event::ReasoningDelta { message_id, .. }
        | Event::ToolCallStarted { message_id, .. } => message_id == id,
        _ => false,
    }
}

/// Takes the messages from `first_id` on, and their events, out of the tables.
fn take_tail(conn: &Connection, session_id: &str, first_id: &str) -> Result<Tail, String> {
    let first_seq: i64 = conn
        .query_row(
            "SELECT seq FROM messages WHERE session_id = ?1 AND id = ?2",
            params![session_id, first_id],
            |r| r.get(0),
        )
        .map_err(err)?;
    let mut messages = Vec::new();
    {
        let mut statement = conn
            .prepare(
                "SELECT seq, body FROM messages WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq",
            )
            .map_err(err)?;
        let rows = statement
            .query_map(params![session_id, first_seq], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(err)?;
        for row in rows {
            let (seq, body) = row.map_err(err)?;
            crate::search::unindex(conn, seq).map_err(err)?;
            if let Ok(message) = serde_json::from_str(&body) {
                messages.push(message);
            }
        }
    }
    conn.execute(
        "DELETE FROM messages WHERE session_id = ?1 AND seq >= ?2",
        params![session_id, first_seq],
    )
    .map_err(err)?;
    // The events from the first one that draws the first message of the branch.
    let mut events = Vec::new();
    let mut cut = None;
    {
        let mut statement = conn
            .prepare("SELECT seq, ts, body FROM events WHERE session_id = ?1 ORDER BY seq")
            .map_err(err)?;
        let rows = statement
            .query_map(params![session_id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(err)?;
        for row in rows {
            let (seq, ts, body) = row.map_err(err)?;
            let Ok(event) = serde_json::from_str::<Event>(&body) else {
                continue;
            };
            if cut.is_none() && mentions(&event, first_id) {
                cut = Some(seq);
            }
            if cut.is_some() {
                events.push(TimedEvent {
                    at: ts.max(0) as u64,
                    event,
                });
            }
        }
    }
    if let Some(cut) = cut {
        conn.execute(
            "DELETE FROM events WHERE session_id = ?1 AND seq >= ?2",
            params![session_id, cut],
        )
        .map_err(err)?;
    }
    Ok(Tail {
        messages,
        events,
        compaction: None,
    })
}

/// Writes a kept branch back at the end of the tables.
fn put_tail(conn: &Connection, session_id: &str, tail: &Tail) -> Result<(), String> {
    for message in &tail.messages {
        let body = serde_json::to_string(message).map_err(err)?;
        conn.execute(
            "INSERT INTO messages (session_id, id, body) VALUES (?1, ?2, ?3)",
            params![session_id, message.id, body],
        )
        .map_err(err)?;
        let at = tail
            .events
            .first()
            .map_or_else(crate::search::now, |e| e.at);
        crate::search::index(conn, conn.last_insert_rowid(), session_id, message, at)
            .map_err(err)?;
    }
    for event in &tail.events {
        let body = serde_json::to_string(&event.event).map_err(err)?;
        conn.execute(
            "INSERT INTO events (session_id, ts, body) VALUES (?1, ?2, ?3)",
            params![session_id, event.at as i64, body],
        )
        .map_err(err)?;
    }
    Ok(())
}

impl Store {
    /// Starts a new, empty branch after `anchor`: the messages from `first_id` on become
    /// a kept branch of that fork. Returns the kept branch.
    pub fn fork(
        &self,
        session_id: &str,
        anchor: &str,
        first_id: &str,
        compaction: Option<Compaction>,
    ) -> Result<Tail, String> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(err)?;
        let mut tail = take_tail(&tx, session_id, first_id)?;
        tail.compaction = compaction;
        let mut record = load(&tx, session_id, anchor)?.unwrap_or_default();
        if record.tails.is_empty() {
            record.tails.push(Some(tail.clone()));
        } else {
            let active = record.active.min(record.tails.len() - 1);
            record.tails[active] = Some(tail.clone());
        }
        record.tails.push(None);
        record.active = record.tails.len() - 1;
        save(&tx, session_id, anchor, &record)?;
        tx.commit().map_err(err)?;
        Ok(tail)
    }

    /// Shows branch `index` of the fork after `anchor`. `first_id` is the first message
    /// of the branch shown now, if it has one. Returns the compaction the chosen branch
    /// was kept with.
    pub fn switch_branch(
        &self,
        session_id: &str,
        anchor: &str,
        first_id: Option<&str>,
        index: usize,
        compaction: Option<Compaction>,
    ) -> Result<Option<Compaction>, String> {
        let conn = lock(&self.conn);
        let tx = conn.unchecked_transaction().map_err(err)?;
        let mut record = load(&tx, session_id, anchor)?.ok_or("There is no such branch.")?;
        if index >= record.tails.len() {
            return Err("There is no such branch.".into());
        }
        if index == record.active {
            return Ok(None);
        }
        let shown = match first_id {
            Some(first_id) => {
                let mut tail = take_tail(&tx, session_id, first_id)?;
                tail.compaction = compaction;
                Some(tail)
            }
            None => None,
        };
        let chosen = record.tails[index].take().unwrap_or_default();
        let mut index = index;
        match shown {
            Some(tail) => record.tails[record.active] = Some(tail),
            // An empty branch is not worth keeping.
            None => {
                record.tails.remove(record.active);
                if index > record.active {
                    index -= 1;
                }
            }
        }
        put_tail(&tx, session_id, &chosen)?;
        record.active = index;
        save(&tx, session_id, anchor, &record)?;
        tx.commit().map_err(err)?;
        Ok(chosen.compaction)
    }

    /// Forks of the shown conversation with more than one branch, in message order.
    pub fn forks(&self, session_id: &str, messages: &[Message]) -> Result<Vec<Fork>, String> {
        let conn = lock(&self.conn);
        let mut out = Vec::new();
        let anchors = std::iter::once("").chain(messages.iter().map(|m| m.id.as_str()));
        for (i, anchor) in anchors.enumerate() {
            let Some(record) = load(&conn, session_id, anchor)? else {
                continue;
            };
            if record.tails.len() < 2 {
                continue;
            }
            out.push(Fork {
                anchor: anchor.to_string(),
                active: record.active as u32,
                count: record.tails.len() as u32,
                first_id: messages.get(i).map(|m| m.id.clone()).unwrap_or_default(),
            });
        }
        Ok(out)
    }

    /// Every branch of every fork of the shown conversation, for export.
    pub fn fork_tails(
        &self,
        session_id: &str,
        messages: &[Message],
    ) -> Result<Vec<ForkTails>, String> {
        let conn = lock(&self.conn);
        let mut out = Vec::new();
        let anchors = std::iter::once("").chain(messages.iter().map(|m| m.id.as_str()));
        for (i, anchor) in anchors.enumerate() {
            let Some(record) = load(&conn, session_id, anchor)? else {
                continue;
            };
            if record.tails.len() < 2 {
                continue;
            }
            let tails = record
                .tails
                .iter()
                .map(|t| match t {
                    Some(t) => t.messages.clone(),
                    None => messages[i.min(messages.len())..].to_vec(),
                })
                .collect();
            out.push(ForkTails {
                anchor: anchor.to_string(),
                active: record.active as u32,
                tails,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::{Role, SessionInfo};

    fn message(id: &str, role: Role) -> Message {
        Message {
            origin: None,
            id: id.into(),
            role,
            text: format!("text {id}"),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_result: None,
            is_error: false,
            trimmed: false,
        }
    }

    fn setup() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("h.db")).unwrap();
        let info: SessionInfo = serde_json::from_value(serde_json::json!({
            "id": "s", "title": "t", "project_path": "/p", "state": "idle",
            "permission_mode": "ask", "provider_id": null, "model": null, "model_info": null,
            "context_tokens": 0, "last_error": null, "created_at": 1, "updated_at": 2,
        }))
        .unwrap();
        store.save_session(&info, &[]).unwrap();
        for (id, role) in [
            ("u1", Role::User),
            ("a1", Role::Assistant),
            ("u2", Role::User),
            ("a2", Role::Assistant),
        ] {
            let m = message(id, role);
            store.append_message("s", &m).unwrap();
            let event = match role {
                Role::User => Event::InputDelivered {
                    queue_id: None,
                    message: m,
                },
                _ => Event::MessageStarted {
                    message_id: id.into(),
                },
            };
            store.append_event("s", &event).unwrap();
        }
        (dir, store)
    }

    fn ids(store: &Store) -> Vec<String> {
        store
            .load_session("s")
            .unwrap()
            .unwrap()
            .2
            .into_iter()
            .map(|m| m.id)
            .collect()
    }

    #[test]
    fn fork_keeps_the_old_branch_and_switching_brings_it_back() {
        let (_dir, store) = setup();
        let kept = store.fork("s", "a1", "u2", None).unwrap();
        assert_eq!(kept.messages.len(), 2);
        assert_eq!(kept.events.len(), 2);
        assert_eq!(ids(&store), ["u1", "a1"]);
        assert_eq!(store.load_events("s").unwrap().len(), 2);
        // The new branch gets its message.
        store
            .append_message("s", &message("u2b", Role::User))
            .unwrap();
        let shown: Vec<Message> = store.load_session("s").unwrap().unwrap().2;
        let forks = store.forks("s", &shown).unwrap();
        assert_eq!(forks.len(), 1);
        assert_eq!((forks[0].active, forks[0].count), (1, 2));
        assert_eq!(forks[0].first_id, "u2b");
        assert!(store
            .search(&henia_protocol::SearchQuery {
                text: "text u2".into(),
                ..Default::default()
            })
            .unwrap()
            .iter()
            .all(|h| h.message_id != "u2"));

        store
            .switch_branch("s", "a1", Some("u2b"), 0, None)
            .unwrap();
        assert_eq!(ids(&store), ["u1", "a1", "u2", "a2"]);
        assert_eq!(store.load_events("s").unwrap().len(), 4);
        let shown: Vec<Message> = store.load_session("s").unwrap().unwrap().2;
        let all = store.fork_tails("s", &shown).unwrap();
        assert_eq!(all[0].tails[1][0].id, "u2b");
        assert_eq!(all[0].tails[0].len(), 2);

        // An empty branch disappears when it is left.
        store.fork("s", "", "u1", None).unwrap();
        assert!(ids(&store).is_empty());
        store.switch_branch("s", "", None, 0, None).unwrap();
        assert_eq!(ids(&store), ["u1", "a1", "u2", "a2"]);
        let shown: Vec<Message> = store.load_session("s").unwrap().unwrap().2;
        assert_eq!(
            store.forks("s", &shown).unwrap().len(),
            1,
            "the nested fork is back, the empty one gone"
        );
    }
}
