//! UI-only history pages. Model context and the legacy snapshot API are untouched.
use crate::{app::Shared, lock};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use henia_protocol::{
    ContentKind, ContentRef, HistoryEntry, HistorySeed, Message, SessionContent, SessionPage,
    TimedEvent,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

const LIMIT: usize = 4 * 1024 * 1024;
const INLINE: usize = 256 * 1024;
const CHUNK: usize = 256 * 1024;
#[derive(Clone, Serialize, Deserialize)]
struct Cursor {
    session: String,
    upper: i64,
    messages: i64,
    before: i64,
    message_before: usize,
    revision: String,
}
#[derive(Serialize, Deserialize)]
struct Reference {
    cursor: Cursor,
    kind: String,
    key: String,
    hash: String,
}
struct Projection {
    owner: std::sync::Weak<Shared>,
    raw_revision: String,
    fingerprint: std::sync::Mutex<Fingerprint>,
    hashes: HashMap<String, String>,
    content: HashMap<String, Arc<Vec<u8>>>,
    events: Vec<(i64, u64)>,
    calls: HashMap<String, HashSet<String>>,
    message_ids: HashSet<String>,
    messages: Vec<Message>,
    upper: i64,
    message_upper: i64,
    revision: String,
}
fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn bytes<T: Serialize>(v: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(v).map_err(error)
}
fn digest(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
fn encode<T: Serialize>(v: &T) -> Result<String, String> {
    Ok(URL_SAFE_NO_PAD.encode(bytes(v)?))
}
fn decode<T: serde::de::DeserializeOwned>(s: &str) -> Result<T, String> {
    if s.len() > 8192 {
        return Err("invalid_history_cursor".into());
    }
    serde_json::from_slice(
        &URL_SAFE_NO_PAD
            .decode(s)
            .map_err(|_| "invalid_history_cursor")?,
    )
    .map_err(|_| "invalid_history_cursor".into())
}

struct Cached {
    projection: Arc<Projection>,
    at: std::time::Instant,
    size: usize,
}
static PROJECTIONS: std::sync::OnceLock<std::sync::Mutex<Vec<Cached>>> = std::sync::OnceLock::new();
fn projections() -> &'static std::sync::Mutex<Vec<Cached>> {
    PROJECTIONS.get_or_init(Default::default)
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    changes: u64,
    version: i64,
}
fn fingerprint(conn: &rusqlite::Connection) -> Result<Fingerprint, String> {
    Ok(Fingerprint {
        changes: conn.total_changes(),
        version: conn
            .query_row("PRAGMA data_version", [], |r| r.get(0))
            .map_err(error)?,
    })
}
// Raw prefix hashing deliberately does not parse JSON or reconstruct payload objects.
fn raw_prefix(
    conn: &rusqlite::Connection,
    id: &str,
    upper: i64,
    messages: i64,
) -> Result<String, String> {
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update(upper.to_le_bytes());
    hash.update(messages.to_le_bytes());
    let mut stmt = conn
        .prepare("SELECT seq,ts,body FROM events WHERE session_id=?1 AND seq<=?2 ORDER BY seq")
        .map_err(error)?;
    let rows = stmt
        .query_map(rusqlite::params![id, upper], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(error)?;
    for row in rows {
        let (seq, at, body) = row.map_err(error)?;
        hash.update(seq.to_le_bytes());
        hash.update(at.to_le_bytes());
        hash.update((body.len() as u64).to_le_bytes());
        hash.update(body.as_bytes());
    }
    let mut stmt = conn
        .prepare("SELECT seq,body FROM messages WHERE session_id=?1 AND seq<=?2 ORDER BY seq")
        .map_err(error)?;
    let rows = stmt
        .query_map(rusqlite::params![id, messages], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(error)?;
    for row in rows {
        let (seq, body) = row.map_err(error)?;
        hash.update(seq.to_le_bytes());
        hash.update((body.len() as u64).to_le_bytes());
        hash.update(body.as_bytes());
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn cached(shared: &Arc<Shared>, id: &str, c: &Cursor) -> Result<Option<Arc<Projection>>, String> {
    let owner = Arc::downgrade(shared);
    let p = {
        let mut cache = lock(projections());
        cache.retain(|v| v.at.elapsed().as_secs() < 120);
        cache
            .iter()
            .find(|v| {
                std::sync::Weak::ptr_eq(&v.projection.owner, &owner)
                    && v.projection.revision == c.revision
            })
            .map(|v| v.projection.clone())
    };
    let Some(p) = p else { return Ok(None) };
    if c.session != id
        || c.upper != p.upper
        || c.messages != p.message_upper
        || c.before < 0
        || c.before > p.upper.saturating_add(1)
        || c.message_before > p.messages.len()
    {
        return Err("history_changed".into());
    }
    let conn = lock(&shared.store.conn);
    let current = fingerprint(&conn)?;
    let mut saved = lock(&p.fingerprint);
    if *saved != current {
        let transaction = conn.unchecked_transaction().map_err(error)?;
        let revision = raw_prefix(&transaction, id, c.upper, c.messages)?;
        transaction.commit().map_err(error)?;
        if revision != p.raw_revision || fingerprint(&conn)? != current {
            return Err("history_changed".into());
        }
        *saved = current;
    }
    Ok(Some(p.clone()))
}
fn projection(
    shared: &Arc<Shared>,
    id: &str,
    cursor: Option<&Cursor>,
) -> Result<Arc<Projection>, String> {
    if let Some(c) = cursor {
        if c.session != id
            || c.upper < 0
            || c.messages < 0
            || c.before < 0
            || c.before > c.upper.saturating_add(1)
        {
            return Err("history_changed".into());
        }
        if let Some(p) = cached(shared, id, c)? {
            return Ok(p);
        }
    }
    let conn = lock(&shared.store.conn);
    let initial_fingerprint = fingerprint(&conn)?;
    let transaction = conn.unchecked_transaction().map_err(error)?;
    let upper: i64 = match cursor {
        Some(c) => c.upper,
        None => conn
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM events WHERE session_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(error)?,
    };
    let message_upper: i64 = match cursor {
        Some(c) => c.messages,
        None => conn
            .query_row(
                "SELECT COALESCE(MAX(seq),0) FROM messages WHERE session_id=?1",
                [id],
                |r| r.get(0),
            )
            .map_err(error)?,
    };
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update(upper.to_le_bytes());
    hash.update(message_upper.to_le_bytes());
    let mut events = Vec::new();
    let mut content = HashMap::new();
    let mut event_statement = transaction
        .prepare("SELECT seq,ts,body FROM events WHERE session_id=?1 AND seq<=?2 ORDER BY seq")
        .map_err(error)?;
    let rows = event_statement
        .query_map(rusqlite::params![id, upper], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
            ))
        })
        .map_err(error)?;
    for row in rows {
        let (seq, at, body) = row.map_err(error)?;
        hash.update(seq.to_le_bytes());
        hash.update(at.to_le_bytes());
        hash.update((body.len() as u64).to_le_bytes());
        hash.update(body.as_bytes());
        if let Ok(event) = serde_json::from_str(&body) {
            let mut timed = TimedEvent {
                at: at.max(0) as u64,
                event,
            };
            crate::apps::settle(std::slice::from_mut(&mut timed));
            content.insert(format!("event:{seq}"), Arc::new(bytes(&timed.event)?));
            events.push((seq, timed.at));
        }
    }
    drop(event_statement);
    let mut messages: Vec<Message> = Vec::new();
    let mut message_statement = transaction
        .prepare("SELECT seq,body FROM messages WHERE session_id=?1 AND seq<=?2 ORDER BY seq")
        .map_err(error)?;
    let rows = message_statement
        .query_map(rusqlite::params![id, message_upper], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(error)?;
    for row in rows {
        let (seq, body) = row.map_err(error)?;
        hash.update(seq.to_le_bytes());
        hash.update((body.len() as u64).to_le_bytes());
        hash.update(body.as_bytes());
        let mut message: Message = serde_json::from_str(&body).map_err(error)?;
        content.insert(
            format!("message:{}", message.id),
            Arc::new(bytes(&message)?),
        );
        // Keep only the identifiers needed by forks and event association.
        message.text = String::new();
        message.reasoning = String::new();
        message.tool_result = None;
        message.origin = None;
        for call in &mut message.tool_calls {
            call.arguments = String::new();
            call.name = String::new();
        }
        messages.push(message);
    }
    drop(message_statement);
    transaction.commit().map_err(error)?;
    let raw_revision = format!("{:x}", hash.finalize());
    let mut revision = raw_revision.clone();
    // Payloads have one immutable representation; only the selected page is decoded.
    let size = content
        .values()
        .map(|b| b.len().saturating_add(1024))
        .sum::<usize>();
    let message_ids = messages.iter().map(|m| m.id.clone()).collect();
    let mut calls: HashMap<String, HashSet<String>> = HashMap::new();
    for message in &messages {
        for call in message
            .tool_call_id
            .iter()
            .chain(message.tool_calls.iter().map(|c| &c.id))
        {
            calls
                .entry(call.clone())
                .or_default()
                .insert(message.id.clone());
        }
    }
    const CACHE_LIMIT: usize = 256 * 1024 * 1024;
    if size > CACHE_LIMIT {
        return Err("history_projection_too_large".into());
    }
    let hashes: HashMap<String, String> = content
        .iter()
        .map(|(key, body)| (key.clone(), digest(body)))
        .collect();
    let mut settled_hash = Sha256::new();
    settled_hash.update(revision.as_bytes());
    for (seq, _) in &events {
        settled_hash.update(hashes[&format!("event:{seq}")].as_bytes());
    }
    for message in &messages {
        settled_hash.update(hashes[&format!("message:{}", message.id)].as_bytes());
    }
    revision = format!("{:x}", settled_hash.finalize());
    if let Some(c) = cursor {
        if c.revision != revision || c.message_before > messages.len() {
            return Err("history_changed".into());
        }
    }
    if fingerprint(&conn)? != initial_fingerprint {
        return Err("history_changed".into());
    }
    let p = Arc::new(Projection {
        hashes,
        owner: Arc::downgrade(shared),
        raw_revision,
        fingerprint: std::sync::Mutex::new(initial_fingerprint),
        content,
        events,
        calls,
        message_ids,
        messages,
        upper,
        message_upper,
        revision,
    });
    let mut cache = lock(projections());
    cache.retain(|v| v.at.elapsed().as_secs() < 120);
    while !cache.is_empty()
        && (cache.len() >= 8 || cache.iter().map(|v| v.size).sum::<usize>() + size > CACHE_LIMIT)
    {
        cache.remove(0);
    }
    cache.push(Cached {
        projection: p.clone(),
        at: std::time::Instant::now(),
        size,
    });
    Ok(p)
}
fn reference(
    c: &Cursor,
    kind: ContentKind,
    key: String,
    body: &[u8],
    message_id: Option<String>,
) -> Result<ContentRef, String> {
    let name = match kind {
        ContentKind::Event => "event",
        ContentKind::Message => "message",
        ContentKind::Snapshot => "snapshot",
    };
    let sha256 = digest(body);
    Ok(ContentRef {
        id: encode(&Reference {
            cursor: c.clone(),
            kind: name.into(),
            key,
            hash: sha256.clone(),
        })?,
        kind,
        bytes: body.len() as u64,
        sha256,
        message_id,
    })
}
// Snapshot refs are immutable, bounded and expiring. Eviction is explicit content_changed.
struct Frozen {
    id: String,
    body: Arc<Vec<u8>>,
    at: std::time::Instant,
}
static FROZEN: std::sync::OnceLock<std::sync::Mutex<Vec<Frozen>>> = std::sync::OnceLock::new();
fn frozen() -> &'static std::sync::Mutex<Vec<Frozen>> {
    FROZEN.get_or_init(Default::default)
}
fn freeze(id: String, body: Vec<u8>) -> Result<(), String> {
    if body.len() > 128 * 1024 * 1024 {
        return Err("history_content_too_large".into());
    }
    let mut cache = lock(frozen());
    cache.retain(|v| v.at.elapsed().as_secs() < 120 && v.id != id);
    while !cache.is_empty()
        && (cache.len() >= 8
            || cache.iter().map(|v| v.body.len()).sum::<usize>() + body.len() > 128 * 1024 * 1024)
    {
        cache.remove(0);
    }
    cache.push(Frozen {
        id,
        body: Arc::new(body),
        at: std::time::Instant::now(),
    });
    Ok(())
}
fn associated(
    event: &henia_protocol::Event,
    projection: &Projection,
) -> Result<HashSet<String>, String> {
    let value = serde_json::to_value(event).map_err(error)?;
    let message_id = value
        .get("message_id")
        .and_then(|v| v.as_str())
        .or_else(|| {
            value
                .get("message")
                .and_then(|v| v.get("id"))
                .and_then(|v| v.as_str())
        });
    let call_id = value.get("call_id").and_then(|v| v.as_str());
    let mut ids = call_id
        .and_then(|id| projection.calls.get(id))
        .cloned()
        .unwrap_or_default();
    if let Some(id) = message_id.filter(|id| projection.message_ids.contains(*id)) {
        ids.insert(id.to_string());
    }
    Ok(ids)
}
fn fits(page: &SessionPage) -> Result<bool, String> {
    // Reserve space for the RPC envelope and a u32 request ID.
    Ok(bytes(page)?.len() + 1024 <= LIMIT)
}
fn minimal(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::String(s) if s.len() > 256 => s.clear(),
        serde_json::Value::Array(a) => a.clear(),
        serde_json::Value::Object(o) => {
            for v in o.values_mut() {
                minimal(v);
            }
        }
        _ => {}
    }
}
pub(crate) fn page(
    shared: &Arc<Shared>,
    id: &str,
    session: &crate::agent::Session,
    token: Option<&str>,
) -> Result<SessionPage, String> {
    let old: Option<Cursor> = token.map(decode).transpose()?;
    let p = projection(shared, id, old.as_ref())?;
    let mut live = session.page_live_snapshot();
    live.forks = shared.store.forks(id, &p.messages)?;
    let c = Cursor {
        session: id.into(),
        upper: p.upper,
        messages: p.message_upper,
        before: old.as_ref().map_or(p.upper.saturating_add(1), |c| c.before),
        message_before: old.as_ref().map_or(p.messages.len(), |c| c.message_before),
        revision: p.revision.clone(),
    };
    let mut selected = Vec::new();
    let mut ids = HashSet::new();
    for (seq, at) in p.events.iter().rev().filter(|(seq, _)| *seq < c.before) {
        if selected.len() == 500 {
            break;
        }
        let event = TimedEvent {
            at: *at,
            event: serde_json::from_slice(&p.content[&format!("event:{seq}")]).map_err(error)?,
        };
        let more = associated(&event.event, &p)?;
        if selected.len() == 500 || (!selected.is_empty() && ids.union(&more).count() > 50) {
            break;
        }
        ids.extend(more.iter().cloned());
        selected.push((*seq, event, more));
    }
    selected.reverse();
    live.messages.clear();
    live.history.clear();
    let mut result = SessionPage {
        message_order: Vec::new(),
        checkpoints: Vec::new(),
        session: live,
        entries: Vec::new(),
        cursor: None,
        revision: p.revision.clone(),
        deferred_messages: Vec::new(),
        snapshot_ref: None,
    };
    let live_bytes = bytes(&result.session)?;
    if live_bytes.len() > INLINE {
        let item = reference(&c, ContentKind::Snapshot, String::new(), &live_bytes, None)?;
        freeze(item.id.clone(), live_bytes)?;
        result.snapshot_ref = Some(item);
        result.session.streaming = None;
        result.session.plan.clear();
        result.session.queued.clear();
        result.session.pending_permission = None;
        result.session.forks.clear();
        // Keep only small metadata here; the exact original info is in snapshot_ref.
        let mut info = serde_json::to_value(&result.session.info).map_err(error)?;
        minimal(&mut info);
        result.session.info = serde_json::from_value(info).map_err(error)?;
        if !fits(&result)? {
            return Err("history_metadata_too_large".into());
        }
    }
    // Reserve the complete deferred representation, including cursor and live state,
    // before spending any inline budget. Shrink only if metadata itself cannot fit.
    let mut first = 0;
    loop {
        result.entries.clear();
        result.deferred_messages.clear();
        ids.clear();
        for (_, _, associated) in &selected[first..] {
            ids.extend(associated.iter().cloned());
        }
        // The stored-message cursor advances independently of the event cursor.
        // Thus imports/orphans and messages without a start event remain reachable.
        if ids.len() > 50 {
            ids = p
                .messages
                .iter()
                .filter(|m| ids.contains(&m.id))
                .take(50)
                .map(|m| m.id.clone())
                .collect();
        }
        let mut message_before = c.message_before;
        while message_before > 0 {
            let message = &p.messages[message_before - 1];
            if ids.len() >= 50 && !ids.contains(&message.id) {
                break;
            }
            ids.insert(message.id.clone());
            message_before -= 1;
        }
        result.message_order = p
            .messages
            .iter()
            .filter(|m| ids.contains(&m.id))
            .map(|m| m.id.clone())
            .collect();
        result.checkpoints.clear();
        for message_id in &result.message_order {
            let first_event = selected[first..]
                .iter()
                .find(|(_, _, associated)| associated.contains(message_id));
            result.checkpoints.push(HistorySeed {
                message_id: message_id.clone(),
                before_index: first_event.map(|(seq, _, _)| seq.to_string()),
            });
        }
        for message in p.messages.iter().filter(|m| ids.contains(&m.id)) {
            result.deferred_messages.push(reference(
                &c,
                ContentKind::Message,
                message.id.clone(),
                &p.content[&format!("message:{}", message.id)],
                Some(message.id.clone()),
            )?);
        }
        for (seq, event, _) in &selected[first..] {
            result.entries.push(HistoryEntry {
                index: seq.to_string(),
                at: event.at,
                event: None,
                deferred: Some(reference(
                    &c,
                    ContentKind::Event,
                    seq.to_string(),
                    &p.content[&format!("event:{seq}")],
                    None,
                )?),
            });
        }
        let boundary = selected.get(first).map_or(0, |(seq, _, _)| *seq);
        result.cursor = if message_before > 0 || p.events.iter().any(|(seq, _)| *seq < boundary) {
            let mut next = c.clone();
            next.before = boundary;
            next.message_before = message_before;
            Some(encode(&next)?)
        } else {
            None
        };
        if fits(&result)? {
            break;
        }
        if selected.len().saturating_sub(first) <= 1 {
            return Err("history_metadata_too_large".into());
        }
        first += 1;
    }
    let mut inline_bytes = 0usize;
    for (i, (seq, event, _)) in selected[first..].iter().enumerate() {
        let size = p.content[&format!("event:{seq}")].len();
        if size > INLINE || inline_bytes + size > 2 * 1024 * 1024 {
            continue;
        }
        let deferred = result.entries[i].deferred.take();
        result.entries[i].event = Some(event.event.clone());
        if fits(&result)? {
            inline_bytes += size;
        } else {
            result.entries[i].event = None;
            result.entries[i].deferred = deferred;
        }
    }
    for message in p.messages.iter().filter(|m| ids.contains(&m.id)) {
        let body = &p.content[&format!("message:{}", message.id)];
        let size = body.len();
        if size > INLINE || inline_bytes + size > 2 * 1024 * 1024 {
            continue;
        }
        let i = result
            .deferred_messages
            .iter()
            .position(|r| r.message_id.as_deref() == Some(message.id.as_str()))
            .unwrap();
        let deferred = result.deferred_messages.remove(i);
        result
            .session
            .messages
            .push(serde_json::from_slice(body).map_err(error)?);
        if fits(&result)? {
            inline_bytes += size;
        } else {
            result.session.messages.pop();
            result.deferred_messages.insert(i, deferred);
        }
    }
    Ok(result)
}
pub(crate) fn content(
    shared: &Arc<Shared>,
    id: &str,
    revision: &str,
    token: &str,
    offset: u64,
) -> Result<SessionContent, String> {
    let r: Reference = decode(token).map_err(|_| "content_changed")?;
    if r.cursor.session != id || r.cursor.revision != revision {
        return Err("content_changed".into());
    }
    let p = projection(shared, id, Some(&r.cursor)).map_err(|_| "content_changed")?;
    let body: Arc<Vec<u8>> = if r.kind == "snapshot" {
        let cache = lock(frozen());
        cache
            .iter()
            .find(|v| v.id == token && v.at.elapsed().as_secs() < 120)
            .map(|v| v.body.clone())
            .ok_or("content_changed")?
    } else {
        p.content
            .get(&format!("{}:{}", r.kind, r.key))
            .cloned()
            .ok_or("content_changed")?
    };
    // The immutable bytes were hashed when their reference was issued.
    if r.kind != "snapshot" && p.hashes.get(&format!("{}:{}", r.kind, r.key)) != Some(&r.hash) {
        return Err("content_changed".into());
    }
    let start = usize::try_from(offset).map_err(|_| "invalid_content_offset")?;
    if start > body.len() {
        return Err("invalid_content_offset".into());
    }
    let end = start.saturating_add(CHUNK).min(body.len());
    Ok(SessionContent {
        data_base64: STANDARD.encode(&body[start..end]),
        next_offset: (end < body.len()).then_some(end as u64),
        total_bytes: body.len() as u64,
        sha256: r.hash,
    })
}

/// Admit before spawning; cancellation never releases a running worker's slot.
pub(crate) async fn run<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    static SLOTS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> = std::sync::OnceLock::new();
    let permit = SLOTS
        .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)))
        .clone()
        .try_acquire_owned()
        .map_err(|_| "history_busy".to_string())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|_| "history_worker_failed".to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use henia_protocol::{Command, Event, ResponseData};

    #[tokio::test]
    async fn pages_keep_message_payloads_and_reject_edits_to_the_frozen_prefix() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        })
        .unwrap();
        let ResponseData::Session { session } = app
            .handle(Command::CreateSession {
                project_path: dir.path().display().to_string(),
                agent_id: None,
                target: None,
                parent_id: None,
                group_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        let id = session.info.id;
        let shared = app.shared();
        for i in 0..60 {
            let message: Message = serde_json::from_value(serde_json::json!({
                "id": format!("m{i}"), "role": "assistant", "text": format!("answer {i}"),
                "reasoning": "reason", "tool_calls": [], "tool_call_id": null,
                "tool_result": null, "is_error": false, "trimmed": false,
            }))
            .unwrap();
            shared.store.append_message(&id, &message).unwrap();
        }
        let session = shared.session(&id).unwrap();
        let first = page(&shared, &id, &session, None).unwrap();
        assert_eq!(first.session.messages.len(), 50);
        assert_eq!(first.session.messages[0].text, "answer 10");
        assert_eq!(first.session.messages[49].reasoning, "reason");
        let cursor = first.cursor.as_deref().unwrap();
        let older = page(&shared, &id, &session, Some(cursor)).unwrap();
        assert_eq!(older.session.messages.len(), 10);
        assert_eq!(older.session.messages[0].text, "answer 0");
        assert!(older.cursor.is_none());
        shared
            .store
            .append_event(
                &id,
                &Event::MessageStarted {
                    message_id: "new".into(),
                },
            )
            .unwrap();
        assert!(page(&shared, &id, &session, Some(cursor)).is_ok());
        let owner = Arc::downgrade(&shared);
        for cached in lock(projections())
            .iter_mut()
            .filter(|entry| std::sync::Weak::ptr_eq(&entry.projection.owner, &owner))
        {
            cached.at = std::time::Instant::now() - std::time::Duration::from_secs(121);
        }
        let expired = page(&shared, &id, &session, Some(cursor))
            .expect("expired cursor must retain the frozen history");
        assert_eq!(expired.revision, first.revision);
        assert_eq!(expired.session.messages[0].text, "answer 0");
        lock(projections())
            .retain(|entry| !std::sync::Weak::ptr_eq(&entry.projection.owner, &owner));
        let evicted = page(&shared, &id, &session, Some(cursor))
            .expect("evicted cursor must retain the frozen history");
        assert_eq!(evicted.revision, first.revision);
        assert_eq!(evicted.session.messages.len(), 10);
        lock(&shared.store.conn)
            .execute(
                "DELETE FROM messages WHERE session_id=?1 AND id='m0'",
                [&id],
            )
            .unwrap();
        assert_eq!(
            page(&shared, &id, &session, Some(cursor)).unwrap_err(),
            "history_changed"
        );
        lock(projections())
            .retain(|entry| !std::sync::Weak::ptr_eq(&entry.projection.owner, &owner));
        assert_eq!(
            page(&shared, &id, &session, Some(cursor)).unwrap_err(),
            "history_changed"
        );
        app.close().await;
    }

    #[tokio::test]
    #[ignore = "requires an explicitly supplied local database; reads only history rows"]
    async fn readonly_real_history_opens_without_starting_its_agents() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        })
        .unwrap();
        let ResponseData::Session { session } = app
            .handle(Command::CreateSession {
                project_path: dir.path().display().to_string(),
                agent_id: None,
                target: None,
                parent_id: None,
                group_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        let source = rusqlite::Connection::open_with_flags(
            std::env::var("HENIA_HISTORY_FIXTURE_DB").unwrap(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let source_id: String = source.query_row("SELECT session_id FROM events GROUP BY session_id ORDER BY SUM(length(body)) DESC LIMIT 1", [], |r| r.get(0)).unwrap();
        let shared = app.shared();
        {
            let mut target = lock(&shared.store.conn);
            let tx = target.transaction().unwrap();
            for table in ["events", "messages"] {
                let mut stmt = source
                    .prepare(&format!(
                        "SELECT {} FROM {table} WHERE session_id=?1 ORDER BY seq",
                        if table == "events" {
                            "ts,body"
                        } else {
                            "id,body"
                        }
                    ))
                    .unwrap();
                let mut rows = stmt.query([&source_id]).unwrap();
                while let Some(row) = rows.next().unwrap() {
                    let body: String = row.get(1).unwrap();
                    if table == "events" {
                        tx.execute(
                            "INSERT INTO events(session_id,ts,body) VALUES(?1,?2,?3)",
                            rusqlite::params![session.info.id, row.get::<_, i64>(0).unwrap(), body],
                        )
                        .unwrap();
                    } else {
                        tx.execute(
                            "INSERT INTO messages(session_id,id,body) VALUES(?1,?2,?3)",
                            rusqlite::params![
                                session.info.id,
                                row.get::<_, String>(0).unwrap(),
                                body
                            ],
                        )
                        .unwrap();
                    }
                }
            }
            tx.commit().unwrap();
        }
        let started = std::time::Instant::now();
        let session = shared.session(&session.info.id).unwrap();
        let first = page(&shared, &session.id, &session, None).expect("real history page");
        assert!(bytes(&first).unwrap().len() < LIMIT);
        assert!(first.cursor.is_some());
        let older = page(&shared, &session.id, &session, first.cursor.as_deref())
            .expect("older real history page");
        assert_eq!(first.revision, older.revision);
        println!(
            "readonly history: first_events={}, older_events={}, elapsed_ms={}",
            first.entries.len(),
            older.entries.len(),
            started.elapsed().as_millis()
        );
        app.close().await;
    }

    #[tokio::test]
    async fn large_history_opens_with_bounded_pages_and_verified_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        })
        .unwrap();
        let ResponseData::Session { session } = app
            .handle(Command::CreateSession {
                project_path: dir.path().display().to_string(),
                agent_id: None,
                target: None,
                parent_id: None,
                group_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        let id = session.info.id;
        let shared = app.shared();
        let event = Event::TextDelta {
            offset: None,
            message_id: "large".into(),
            text: "x".repeat(1024 * 1024),
        };
        for _ in 0..70 {
            shared.store.append_event(&id, &event).unwrap();
        }
        let ResponseData::SessionPage { page } = app
            .handle(Command::GetSessionPage {
                session_id: id.clone(),
                cursor: None,
            })
            .await
            .expect("large history must return its first page")
        else {
            panic!("page")
        };
        assert!(bytes(&page).unwrap().len() < LIMIT);
        assert_eq!(page.entries.len(), 70);
        let reference = page.entries[0].deferred.as_ref().unwrap();
        let owner = Arc::downgrade(&shared);
        for cached in lock(projections())
            .iter_mut()
            .filter(|entry| std::sync::Weak::ptr_eq(&entry.projection.owner, &owner))
        {
            cached.at = std::time::Instant::now() - std::time::Duration::from_secs(121);
        }
        let mut collected = Vec::new();
        loop {
            let chunk = content(
                &shared,
                &id,
                &page.revision,
                &reference.id,
                collected.len() as u64,
            )
            .unwrap();
            let part = STANDARD.decode(chunk.data_base64).unwrap();
            assert!(part.len() <= CHUNK);
            collected.extend(part);
            if chunk.next_offset.is_none() {
                break;
            }
        }
        assert_eq!(digest(&collected), reference.sha256);
        assert_eq!(collected, bytes(&event).unwrap());
        app.close().await;
    }
}
