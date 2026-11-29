//! Full text search over the content of all sessions: what the user and the model wrote,
//! the tool calls and their results.
//!
//! An SQLite FTS5 table with the trigram tokenizer: it finds parts of words, and text in
//! languages without spaces between words. Its rowid is the `seq` of the message, so the
//! index is kept as messages are written, changed and removed. Sessions stored before the
//! index existed are indexed in the background, a few hundred messages at a time.

use henia_protocol::{EngineKind, Message, Role, SearchHit, SearchQuery, SessionInfo};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension};

use crate::store::Store;
use crate::{lock, now_ms};

/// Text of one message kept in the index, at most.
const MAX_INDEXED_CHARS: usize = 20_000;
const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;
/// Messages indexed per step of the background pass.
const BACKFILL_BATCH: i64 = 300;
/// Older messages still to index: everything up to this `seq`.
const BACKFILL_UPTO: &str = "search:backfill_upto";
const BACKFILL_DONE: &str = "search:backfill_done";

pub(crate) const START: char = '\u{1}';
pub(crate) const END: char = '\u{2}';

/// Creates the index. On a database that had messages before, marks them for the
/// background pass.
pub(crate) fn create(conn: &Connection) -> rusqlite::Result<()> {
    let exists: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'search'",
            [],
            |_| Ok(true),
        )
        .optional()?
        .unwrap_or(false);
    if exists {
        return Ok(());
    }
    conn.execute_batch(
        "CREATE VIRTUAL TABLE search USING fts5(
            body, session_id UNINDEXED, message_id UNINDEXED, role UNINDEXED, at UNINDEXED,
            tokenize = 'trigram');",
    )?;
    let upto: i64 = conn.query_row("SELECT COALESCE(MAX(seq), 0) FROM messages", [], |r| {
        r.get(0)
    })?;
    conn.execute(
        "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
        params![BACKFILL_UPTO, upto.to_string()],
    )?;
    Ok(())
}

/// What of a message is searchable.
fn text_of(message: &Message) -> String {
    let mut text = message.text.clone();
    for call in &message.tool_calls {
        text.push('\n');
        text.push_str(&call.name);
        text.push(' ');
        text.push_str(&call.arguments);
    }
    if message.tool_result.is_some() {
        let mut full = message.clone();
        // Dropped from the model context, still worth finding.
        full.trimmed = false;
        text.push('\n');
        text.push_str(&crate::agent::result_text(&full));
    }
    if text.chars().count() > MAX_INDEXED_CHARS {
        text = text.chars().take(MAX_INDEXED_CHARS).collect();
    }
    text
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
    }
}

fn role_of(name: &str) -> Role {
    match name {
        "user" => Role::User,
        "assistant" => Role::Assistant,
        _ => Role::Tool,
    }
}

/// Indexes the message stored at `seq`, replacing what was indexed for it.
pub(crate) fn index(
    conn: &Connection,
    seq: i64,
    session_id: &str,
    message: &Message,
    at: u64,
) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM search WHERE rowid = ?1", params![seq])?;
    let text = text_of(message);
    if text.trim().is_empty() {
        return Ok(());
    }
    conn.execute(
        "INSERT INTO search (rowid, body, session_id, message_id, role, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            seq,
            text,
            session_id,
            message.id,
            role_name(message.role),
            at as i64
        ],
    )?;
    Ok(())
}

pub(crate) fn unindex(conn: &Connection, seq: i64) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM search WHERE rowid = ?1", params![seq])?;
    Ok(())
}

impl Store {
    /// One step of the background pass over messages stored before the index existed.
    /// Returns false once nothing is left.
    pub fn index_backlog(&self) -> Result<bool, String> {
        let conn = lock(&self.conn);
        let get = |key: &str| -> i64 {
            conn.query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
        };
        let (upto, done) = (get(BACKFILL_UPTO), get(BACKFILL_DONE));
        if done >= upto {
            return Ok(false);
        }
        let rows: Vec<(i64, String, String, Option<String>)> = {
            let mut statement = conn
                .prepare(
                    "SELECT m.seq, m.session_id, m.body, s.info FROM messages m
                     LEFT JOIN sessions s ON s.id = m.session_id
                     WHERE m.seq > ?1 AND m.seq <= ?2 ORDER BY m.seq LIMIT ?3",
                )
                .map_err(|e| e.to_string())?;
            let rows = statement
                .query_map(params![done, upto, BACKFILL_BATCH], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })
                .map_err(|e| e.to_string())?;
            rows.filter_map(Result::ok).collect()
        };
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let mut last = upto;
        for (seq, session_id, body, info) in &rows {
            last = *seq;
            let Ok(message) = serde_json::from_str::<Message>(body) else {
                continue;
            };
            // Older messages have no time of their own: the session's last change stands in.
            let at = info
                .as_deref()
                .and_then(|i| serde_json::from_str::<SessionInfo>(i).ok())
                .map_or(0, |i| i.updated_at);
            index(&tx, *seq, session_id, &message, at).map_err(|e| e.to_string())?;
        }
        if rows.len() < BACKFILL_BATCH as usize {
            last = upto;
        }
        tx.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES (?1, ?2)",
            params![BACKFILL_DONE, last.to_string()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(last < upto)
    }

    pub fn indexing(&self) -> bool {
        let conn = lock(&self.conn);
        let get = |key: &str| -> i64 {
            conn.query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
        };
        get(BACKFILL_DONE) < get(BACKFILL_UPTO)
    }

    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>, String> {
        let words: Vec<&str> = query.text.split_whitespace().collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        // Trigrams match words of three characters or more; shorter ones are matched as
        // plain substrings.
        let (long, short): (Vec<&str>, Vec<&str>) =
            words.iter().partition(|w| w.chars().count() >= 3);
        let mut sql = String::from(
            "SELECT search.session_id, search.message_id, search.role, search.at, s.info, ",
        );
        let mut args: Vec<rusqlite::types::Value> = Vec::new();
        if long.is_empty() {
            sql.push_str("substr(search.body, 1, 160) FROM search JOIN sessions s ON s.id = search.session_id WHERE 1 = 1");
        } else {
            sql.push_str(&format!(
                "snippet(search, 0, '{START}', '{END}', '…', 16) FROM search
                 JOIN sessions s ON s.id = search.session_id WHERE search MATCH ?"
            ));
            let phrase = long
                .iter()
                .map(|w| format!("\"{}\"", w.replace('"', "\"\"")))
                .collect::<Vec<_>>()
                .join(" ");
            args.push(phrase.into());
        }
        for word in &short {
            sql.push_str(" AND search.body LIKE ? ESCAPE '\\'");
            let escaped = word
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            args.push(format!("%{escaped}%").into());
        }
        if let Some(project) = &query.project_path {
            sql.push_str(" AND json_extract(s.info, '$.project_path') = ?");
            args.push(project.clone().into());
        }
        if let Some(engine) = &query.engine {
            if engine == "henia" {
                sql.push_str(" AND json_extract(s.info, '$.engine.kind') = 'henia'");
            } else {
                sql.push_str(" AND json_extract(s.info, '$.engine.agent_id') = ?");
                args.push(engine.clone().into());
            }
        }
        if let Some(from) = query.from {
            sql.push_str(" AND search.at >= ?");
            args.push((from as i64).into());
        }
        if let Some(to) = query.to {
            sql.push_str(" AND search.at <= ?");
            args.push((to as i64).into());
        }
        sql.push_str(if long.is_empty() {
            " ORDER BY search.at DESC"
        } else {
            " ORDER BY rank"
        });
        let limit = query.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
        sql.push_str(&format!(" LIMIT {limit}"));
        let conn = lock(&self.conn);
        let mut statement = conn.prepare(&sql).map_err(|e| e.to_string())?;
        let rows = statement
            .query_map(params_from_iter(args), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(|e| format!("Search failed: {e}"))?;
        let mut hits = Vec::new();
        for row in rows {
            let (session_id, message_id, role, at, info, snippet) =
                row.map_err(|e| format!("Search failed: {e}"))?;
            let Ok(info) = serde_json::from_str::<SessionInfo>(&info) else {
                continue;
            };
            let role = role_of(&role);
            let call_id = if role == Role::Tool {
                conn.query_row(
                    "SELECT body FROM messages WHERE session_id = ?1 AND id = ?2",
                    params![session_id, message_id],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|b| serde_json::from_str::<Message>(&b).ok())
                .and_then(|m| m.tool_call_id)
            } else {
                None
            };
            let snippet = if long.is_empty() {
                mark(&snippet, &short)
            } else {
                snippet
            };
            hits.push(SearchHit {
                session_id,
                title: info.title.clone(),
                project_path: info.project_path.clone(),
                engine: match info.engine.kind {
                    EngineKind::Henia => "Henia".to_string(),
                    EngineKind::Agent => info
                        .engine
                        .agent_name
                        .clone()
                        .or(info.engine.agent_id.clone())
                        .unwrap_or_default(),
                },
                message_id,
                call_id,
                role,
                snippet: snippet.split_whitespace().collect::<Vec<_>>().join(" "),
                at: at.max(0) as u64,
            });
        }
        Ok(hits)
    }
}

/// Marks short words in a plain excerpt the way `snippet()` marks matches.
fn mark(text: &str, words: &[&str]) -> String {
    let lower = text.to_lowercase();
    let Some((start, len)) = words
        .iter()
        .filter_map(|w| lower.find(&w.to_lowercase()).map(|i| (i, w.len())))
        .min()
    else {
        return text.to_string();
    };
    if lower.len() != text.len() || !text.is_char_boundary(start + len) {
        return text.to_string();
    }
    format!(
        "{}{START}{}{END}{}",
        &text[..start],
        &text[start..start + len],
        &text[start + len..]
    )
}

/// The time a message is indexed with as it is written.
pub(crate) fn now() -> u64 {
    now_ms()
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::{PermissionMode, SessionState, ToolCall, ToolResult};

    fn info(id: &str, project: &str) -> SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": format!("Session {id}"), "project_path": project,
            "state": "idle", "permission_mode": "ask", "provider_id": null, "model": null,
            "model_info": null, "context_tokens": 0, "last_error": null,
            "created_at": 1, "updated_at": 2,
        }))
        .map(|mut i: SessionInfo| {
            i.state = SessionState::Idle;
            i.permission_mode = PermissionMode::Ask;
            i
        })
        .unwrap()
    }

    fn message(id: &str, role: Role, text: &str) -> Message {
        Message {
            origin: None,
            id: id.into(),
            role,
            text: text.into(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_result: None,
            is_error: false,
            trimmed: false,
        }
    }

    fn query(text: &str) -> SearchQuery {
        SearchQuery {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn finds_messages_tool_calls_and_results_with_filters() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("h.db")).unwrap();
        store.save_session(&info("a", "/p1"), &[]).unwrap();
        store.save_session(&info("b", "/p2"), &[]).unwrap();
        store
            .append_message("a", &message("m1", Role::User, "Fix the flaky parser test"))
            .unwrap();
        let mut call = message("m2", Role::Assistant, "");
        call.tool_calls.push(ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"src/lexer.rs"}"#.into(),
        });
        store.append_message("a", &call).unwrap();
        let mut result = message("m3", Role::Tool, "");
        result.tool_result = Some(ToolResult::Text {
            text: "Привет, мир: ошибка в разборе".into(),
        });
        result.trimmed = true;
        store.append_message("a", &result).unwrap();
        store
            .append_message("b", &message("m4", Role::User, "parser in another project"))
            .unwrap();

        let hits = store.search(&query("parser")).unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits[0].snippet.contains(START));
        assert_eq!(
            store.search(&query("lexer.rs")).unwrap()[0].message_id,
            "m2"
        );
        assert_eq!(store.search(&query("ошибка")).unwrap()[0].message_id, "m3");
        // Two letters: a plain substring.
        assert_eq!(store.search(&query("мир")).unwrap().len(), 1);
        assert_eq!(store.search(&query("ми")).unwrap().len(), 1);

        let only_p2 = SearchQuery {
            project_path: Some("/p2".into()),
            ..query("parser")
        };
        let hits = store.search(&only_p2).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, "b");
        let later = SearchQuery {
            from: Some(now() + 60_000),
            ..query("parser")
        };
        assert!(store.search(&later).unwrap().is_empty());

        // Changed and removed messages follow.
        store
            .update_message("b", &message("m4", Role::User, "nothing to see"))
            .unwrap();
        assert_eq!(store.search(&query("parser")).unwrap().len(), 1);
        store.delete_message("a", "m1").unwrap();
        assert!(store.search(&query("parser")).unwrap().is_empty());
        // Quotes and operators are just text.
        assert!(store.search(&query("\"a\" OR NEAR(")).is_ok());
    }

    #[test]
    fn older_messages_are_indexed_in_the_background() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("h.db");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE sessions (id TEXT PRIMARY KEY, updated_at INTEGER NOT NULL,
                    info TEXT NOT NULL, plan TEXT NOT NULL);
                 CREATE TABLE messages (seq INTEGER PRIMARY KEY AUTOINCREMENT,
                    session_id TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL);",
            )
            .unwrap();
            let body = serde_json::to_string(&info("a", "/p")).unwrap();
            conn.execute(
                "INSERT INTO sessions VALUES ('a', 2, ?1, '[]')",
                params![body],
            )
            .unwrap();
            for i in 0..700 {
                let m = message(&format!("m{i}"), Role::User, &format!("old note {i} zebra"));
                conn.execute(
                    "INSERT INTO messages (session_id, id, body) VALUES ('a', ?1, ?2)",
                    params![m.id, serde_json::to_string(&m).unwrap()],
                )
                .unwrap();
            }
        }
        let store = Store::open(&path).unwrap();
        assert!(store.indexing());
        while store.index_backlog().unwrap() {}
        assert!(!store.indexing());
        let all = SearchQuery {
            limit: Some(200),
            ..query("zebra")
        };
        assert_eq!(store.search(&all).unwrap().len(), 200);
        assert_eq!(store.search(&query("note 699")).unwrap().len(), 1);
    }
}
