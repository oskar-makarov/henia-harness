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
use rusqlite::OptionalExtension;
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
/// Where the history of a session is, never what it holds: a session of any size opens,
/// because bodies are read from the store only for the page or fragment asked for.
struct Projection {
    owner: std::sync::Weak<Shared>,
    prefix: Prefix,
    fingerprint: std::sync::Mutex<Fingerprint>,
    events: Vec<(i64, u64)>,
    calls: HashMap<String, HashSet<String>>,
    /// Row of every message by its id.
    message_rows: HashMap<String, i64>,
    messages: Vec<Message>,
    upper: i64,
    message_upper: i64,
    revision: String,
}
/// A body as it goes to the client. The bytes stay only while they are small enough to inline.
struct Body {
    small: Option<Vec<u8>>,
    size: usize,
    sha256: String,
}
impl Body {
    fn new(body: Vec<u8>) -> Self {
        Self {
            size: body.len(),
            sha256: digest(&body),
            small: (body.len() <= INLINE).then_some(body),
        }
    }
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
/// Rows and stored bytes up to a bound. SQLite answers `octet_length` from the row header, so
/// this never reads the bodies. A body changed in place at the same length goes unseen here;
/// every fragment is still checked against its own hash when it is read.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Prefix {
    events: i64,
    event_bytes: i64,
    messages: i64,
    message_bytes: i64,
}
fn prefix(
    conn: &rusqlite::Connection,
    id: &str,
    upper: i64,
    messages: i64,
) -> Result<Prefix, String> {
    let count = |table: &str, upper: i64| -> Result<(i64, i64), String> {
        conn.query_row(
            &format!(
                "SELECT COUNT(*), COALESCE(SUM(octet_length(body)),0) FROM {table} \
                 WHERE session_id=?1 AND seq<=?2"
            ),
            rusqlite::params![id, upper],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(error)
    };
    let (events, event_bytes) = count("events", upper)?;
    let (messages, message_bytes) = count("messages", messages)?;
    Ok(Prefix {
        events,
        event_bytes,
        messages,
        message_bytes,
    })
}
/// One stored event as the client sees it. `None`: an older core wrote it and it no longer parses.
fn event_at(shared: &Shared, id: &str, seq: i64) -> Result<Option<henia_protocol::Event>, String> {
    let (at, body): (i64, String) = lock(&shared.store.conn)
        .query_row(
            "SELECT ts,body FROM events WHERE seq=?1 AND session_id=?2",
            rusqlite::params![seq, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(error)?
        .ok_or("history_changed")?;
    let Ok(event) = serde_json::from_str(&body) else {
        return Ok(None);
    };
    let mut timed = TimedEvent {
        at: at.max(0) as u64,
        event,
    };
    crate::apps::settle(std::slice::from_mut(&mut timed));
    Ok(Some(timed.event))
}
fn message_at(shared: &Shared, id: &str, seq: i64) -> Result<Vec<u8>, String> {
    let body: String = lock(&shared.store.conn)
        .query_row(
            "SELECT body FROM messages WHERE seq=?1 AND session_id=?2",
            rusqlite::params![seq, id],
            |r| r.get(0),
        )
        .optional()
        .map_err(error)?
        .ok_or("history_changed")?;
    let message: Message = serde_json::from_str(&body).map_err(error)?;
    bytes(&message)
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
        let now = prefix(&transaction, id, c.upper, c.messages)?;
        transaction.commit().map_err(error)?;
        if now != p.prefix || fingerprint(&conn)? != current {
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
    let stored = prefix(&transaction, id, upper, message_upper)?;
    let mut event_statement = transaction
        .prepare("SELECT seq,ts FROM events WHERE session_id=?1 AND seq<=?2 ORDER BY seq")
        .map_err(error)?;
    let events = event_statement
        .query_map(rusqlite::params![id, upper], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?.max(0) as u64))
        })
        .map_err(error)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(error)?;
    drop(event_statement);
    let mut messages: Vec<Message> = Vec::new();
    let mut message_rows = HashMap::new();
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
        let mut message: Message = serde_json::from_str(&body).map_err(error)?;
        message_rows.insert(message.id.clone(), seq);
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
    let revision = digest(
        format!(
            "{id}:{upper}:{message_upper}:{}:{}:{}:{}",
            stored.events, stored.event_bytes, stored.messages, stored.message_bytes
        )
        .as_bytes(),
    );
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
    if let Some(c) = cursor {
        if c.revision != revision || c.message_before > messages.len() {
            return Err("history_changed".into());
        }
    }
    if fingerprint(&conn)? != initial_fingerprint {
        return Err("history_changed".into());
    }
    let p = Arc::new(Projection {
        owner: Arc::downgrade(shared),
        prefix: stored,
        fingerprint: std::sync::Mutex::new(initial_fingerprint),
        events,
        calls,
        message_rows,
        messages,
        upper,
        message_upper,
        revision,
    });
    let mut cache = lock(projections());
    cache.retain(|v| v.at.elapsed().as_secs() < 120);
    while cache.len() >= 8 {
        cache.remove(0);
    }
    cache.push(Cached {
        projection: p.clone(),
        at: std::time::Instant::now(),
    });
    Ok(p)
}
fn reference(
    c: &Cursor,
    kind: ContentKind,
    key: String,
    size: usize,
    sha256: String,
    message_id: Option<String>,
) -> Result<ContentRef, String> {
    let name = match kind {
        ContentKind::Event => "event",
        ContentKind::Message => "message",
        ContentKind::Snapshot => "snapshot",
    };
    Ok(ContentRef {
        id: encode(&Reference {
            cursor: c.clone(),
            kind: name.into(),
            key,
            hash: sha256.clone(),
        })?,
        kind,
        bytes: size as u64,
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
    if let Some(id) = message_id.filter(|id| projection.message_rows.contains_key(*id)) {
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
        let Some(event) = event_at(shared, id, *seq)? else {
            continue;
        };
        let more = associated(&event, &p)?;
        if selected.len() == 500 || (!selected.is_empty() && ids.union(&more).count() > 50) {
            break;
        }
        ids.extend(more.iter().cloned());
        let body = Body::new(bytes(&event)?);
        selected.push((*seq, *at, body, more));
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
        let sha256 = digest(&live_bytes);
        let item = reference(
            &c,
            ContentKind::Snapshot,
            String::new(),
            live_bytes.len(),
            sha256,
            None,
        )?;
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
    let mut bodies: HashMap<String, Body> = HashMap::new();
    loop {
        result.entries.clear();
        result.deferred_messages.clear();
        ids.clear();
        for (_, _, _, associated) in &selected[first..] {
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
                .find(|(_, _, _, associated)| associated.contains(message_id));
            result.checkpoints.push(HistorySeed {
                message_id: message_id.clone(),
                before_index: first_event.map(|(seq, ..)| seq.to_string()),
            });
        }
        for message in p.messages.iter().filter(|m| ids.contains(&m.id)) {
            if !bodies.contains_key(&message.id) {
                let body = Body::new(message_at(shared, id, p.message_rows[&message.id])?);
                bodies.insert(message.id.clone(), body);
            }
            let body = &bodies[&message.id];
            result.deferred_messages.push(reference(
                &c,
                ContentKind::Message,
                message.id.clone(),
                body.size,
                body.sha256.clone(),
                Some(message.id.clone()),
            )?);
        }
        for (seq, at, body, _) in &selected[first..] {
            result.entries.push(HistoryEntry {
                index: seq.to_string(),
                at: *at,
                event: None,
                deferred: Some(reference(
                    &c,
                    ContentKind::Event,
                    seq.to_string(),
                    body.size,
                    body.sha256.clone(),
                    None,
                )?),
            });
        }
        let boundary = selected.get(first).map_or(0, |(seq, ..)| *seq);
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
    for (i, (_, _, body, _)) in selected[first..].iter().enumerate() {
        let size = body.size;
        let Some(body) = body
            .small
            .as_ref()
            .filter(|_| inline_bytes + size <= 2 * 1024 * 1024)
        else {
            continue;
        };
        let deferred = result.entries[i].deferred.take();
        result.entries[i].event = Some(serde_json::from_slice(body).map_err(error)?);
        if fits(&result)? {
            inline_bytes += size;
        } else {
            result.entries[i].event = None;
            result.entries[i].deferred = deferred;
        }
    }
    for message in p.messages.iter().filter(|m| ids.contains(&m.id)) {
        let size = bodies[&message.id].size;
        let Some(body) = bodies[&message.id]
            .small
            .as_ref()
            .filter(|_| inline_bytes + size <= 2 * 1024 * 1024)
        else {
            continue;
        };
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
/// The body behind a reference, read again from the store and checked against its hash. The
/// last few stay for the next chunks of the same body.
fn fragment(
    shared: &Shared,
    p: &Projection,
    id: &str,
    token: &str,
    r: &Reference,
) -> Result<Arc<Vec<u8>>, String> {
    static BODIES: std::sync::Mutex<Vec<Frozen>> = std::sync::Mutex::new(Vec::new());
    {
        let mut cache = lock(&BODIES);
        cache.retain(|v| v.at.elapsed().as_secs() < 120);
        if let Some(kept) = cache.iter().find(|v| v.id == token) {
            return Ok(kept.body.clone());
        }
    }
    let body = match r.kind.as_str() {
        "event" => {
            let seq = r.key.parse().map_err(|_| "content_changed")?;
            let event = event_at(shared, id, seq).map_err(|_| "content_changed")?;
            bytes(&event.ok_or("content_changed")?)?
        }
        "message" => {
            let seq = *p.message_rows.get(&r.key).ok_or("content_changed")?;
            message_at(shared, id, seq).map_err(|_| "content_changed")?
        }
        _ => return Err("content_changed".into()),
    };
    if digest(&body) != r.hash {
        return Err("content_changed".into());
    }
    let body = Arc::new(body);
    if body.len() > CHUNK {
        let mut cache = lock(&BODIES);
        while !cache.is_empty()
            && cache.iter().map(|v| v.body.len()).sum::<usize>() + body.len() > 64 * 1024 * 1024
        {
            cache.remove(0);
        }
        cache.push(Frozen {
            id: token.into(),
            body: body.clone(),
            at: std::time::Instant::now(),
        });
    }
    Ok(body)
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
        fragment(shared, &p, id, token, &r)?
    };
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

    #[tokio::test]
    async fn a_history_larger_than_memory_limits_still_opens() {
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
        // 300 MB of old output under 600 short events.
        lock(&shared.store.conn)
            .execute_batch(&format!(
                "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<900) \
                 INSERT INTO events(session_id,ts,body) SELECT '{id}',i, \
                 '{{\"type\":\"TextDelta\",\"message_id\":\"m\",\"text\":\"' || \
                 CASE WHEN i<=300 THEN hex(zeroblob(524288)) ELSE 'short' END || '\"}}' FROM n;"
            ))
            .unwrap();
        let session = shared.session(&id).unwrap();
        let first = page(&shared, &id, &session, None).expect("a heavy history must open");
        assert_eq!(first.entries.len(), 500);
        assert!(first.entries.iter().all(|e| e.event.is_some()));
        let older = page(&shared, &id, &session, first.cursor.as_deref()).unwrap();
        assert_eq!(older.revision, first.revision);
        let heavy = older
            .entries
            .iter()
            .find_map(|e| e.deferred.as_ref())
            .expect("old output is fetched on request");
        let chunk = content(&shared, &id, &older.revision, &heavy.id, 0).unwrap();
        assert!(chunk.total_bytes > 1024 * 1024);
        assert_eq!(chunk.next_offset, Some(CHUNK as u64));
        app.close().await;
    }
}
