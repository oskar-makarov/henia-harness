//! Long-term memory: GAIM, a remote MCP server with an OAuth sign-in, built in and shown as
//! its own feature rather than as one more connector. Inside it is an ordinary MCP server
//! with a fixed id; while it is connected the system message gets a visible block telling
//! the agent how to use it.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use henia_protocol::{
    Event, McpStatus, McpTransport, MemoryState, MemoryStatus, MemoryUsage, PromptBlock,
};
use serde_json::{json, Value};

use crate::app::Shared;
use crate::mcp::{self, McpConfig};
use crate::{lock, oauth};

/// The id of the built-in server among the MCP servers.
pub const SERVER_ID: &str = "memory";
/// The name its tools are prefixed with: `mcp__memory__<tool>`.
const NAME: &str = "Memory";
pub const DEFAULT_URL: &str = "https://gaim.tech/mcp";
const URL: &str = "memory_url";
const PROMPT: &str = "memory_prompt";
const IN_PROMPT: &str = "memory_in_prompt";
pub const BLOCK_ID: &str = "memory";

/// Tools of the server that only read, checked against their descriptions. They run
/// without a question in every mode; the others (saving, changing, deleting records)
/// follow the usual rules for MCP tools. Left out on purpose: `team_inbox` marks what it
/// returns as read, `team_urgent` sets a mark and `memory_conflicts` can close a pair.
pub const READ_TOOLS: &[&str] = &[
    "memory_search",
    "memory_get",
    "memory_get_project",
    "memory_get_identity",
    "memory_list_projects",
    "memory_recent",
    "memory_context",
    "memory_history",
    USAGE_TOOL,
    "search",
    "fetch",
];

/// The read-only tool that reports the records of the plan and its limit. Older servers
/// do not have it; then nothing about the limit is shown.
pub const USAGE_TOOL: &str = "memory_usage";
/// How often the reading is renewed while no save asks for it sooner.
pub const USAGE_EVERY: Duration = Duration::from_secs(600);

/// A sign-in under way and the last error, beside the server's own state.
#[derive(Default)]
pub struct Memory {
    renewing: tokio::sync::Mutex<()>,
    signing_in: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
    /// The last reading of `memory_usage`, or what a refused save said.
    usage: Mutex<Option<MemoryUsage>>,
    /// When `memory_usage` was last asked.
    checked: Mutex<Option<Instant>>,
}

/// The server's address. Tests point it at a local server.
pub(crate) fn url(shared: &Shared) -> String {
    shared
        .store
        .setting(URL)
        .ok()
        .flatten()
        .unwrap_or_else(|| DEFAULT_URL.to_string())
}

#[doc(hidden)]
pub(crate) fn set_url(shared: &Shared, url: &str) -> Result<(), String> {
    shared.store.set_setting(URL, Some(url))
}

/// Host and path, so `https://GAIM.tech/mcp/` is the same server as `https://gaim.tech/mcp`.
fn normal(url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(url.trim()).ok()?;
    Some(format!(
        "{}{}",
        parsed.host_str()?.to_lowercase(),
        parsed.path().trim_end_matches('/')
    ))
}

/// Whether an address is the memory server, which cannot be added a second time.
pub fn is_memory_url(store: &crate::store::Store, url: &str) -> bool {
    let memory = store
        .setting(URL)
        .ok()
        .flatten()
        .unwrap_or_else(|| DEFAULT_URL.to_string());
    normal(url).is_some() && normal(url) == normal(&memory)
}

fn stored(shared: &Shared) -> Option<McpConfig> {
    mcp::configs(&shared.store)
        .into_iter()
        .find(|c| c.id == SERVER_ID)
}

fn config(shared: &Shared) -> McpConfig {
    McpConfig {
        id: SERVER_ID.into(),
        name: NAME.into(),
        enabled: true,
        transport: McpTransport::Http { url: url(shared) },
        secret_names: Vec::new(),
        oauth: true,
        imported_from: None,
    }
}

fn server_status(shared: &Shared) -> Option<McpStatus> {
    stored(shared).map(|c| shared.mcp.info(&c, &shared.secrets).status)
}

/// Whether memory is connected and its tools are there.
pub(crate) fn connected(shared: &Shared) -> bool {
    server_status(shared) == Some(McpStatus::Connected)
}

pub(crate) fn status(shared: &Shared) -> MemoryStatus {
    let signing_in = lock(&shared.memory.signing_in).clone();
    let mut error = lock(&shared.memory.error).clone();
    let state = match server_status(shared) {
        None | Some(McpStatus::Disabled) => MemoryState::Off,
        _ if signing_in.is_some() => MemoryState::SigningIn,
        Some(McpStatus::Connected) => MemoryState::Connected,
        Some(McpStatus::Connecting) => MemoryState::SigningIn,
        Some(McpStatus::NeedsLogin) => {
            error.get_or_insert_with(|| {
                "The sign-in is no longer valid. Reconnect to sign in again.".into()
            });
            MemoryState::Expired
        }
        Some(McpStatus::Failed) => {
            if error.is_none() {
                error = stored(shared).and_then(|c| shared.mcp.info(&c, &shared.secrets).error);
            }
            MemoryState::Error
        }
    };
    MemoryStatus {
        state,
        error: if state == MemoryState::Connected {
            None
        } else {
            error
        },
        url: url(shared),
        sign_in_url: signing_in,
        tools: shared.mcp.tools(SERVER_ID).unwrap_or_default(),
        prompt: prompt_text(shared),
        default_prompt: default_prompt(shared),
        in_prompt: in_prompt(shared),
        usage: if state == MemoryState::Connected {
            lock(&shared.memory.usage).clone()
        } else {
            None
        },
    }
}

/// Tells the clients the memory status changed.
fn emit(shared: &Shared) {
    let _ = shared.events.send((
        String::new(),
        Event::MemoryUpdated {
            memory: status(shared),
        },
    ));
}

/// Replaces the reading; the clients hear of it when it changed.
fn set_usage(shared: &Shared, usage: Option<MemoryUsage>) {
    let changed = {
        let mut current = lock(&shared.memory.usage);
        let changed = *current != usage;
        *current = usage;
        changed
    };
    if changed {
        emit(shared);
    }
}

/// The reading in a `memory_usage` answer: its `structuredContent`, else its text as JSON.
pub(crate) fn parse_usage(structured: &Value, text: &str) -> Option<MemoryUsage> {
    let parsed;
    let value = if structured.is_object() {
        structured
    } else {
        parsed = serde_json::from_str::<Value>(text.trim()).ok()?;
        &parsed
    };
    value.get("records_used")?.as_u64()?;
    let mut usage: MemoryUsage = serde_json::from_value(value.clone()).ok()?;
    if !(usage.warn_at > 0.0 && usage.warn_at <= 1.0) {
        usage.warn_at = 0.8;
    }
    Some(usage)
}

/// A save the server refused because the plan is full: `Some` with the upgrade address
/// when it gave one.
pub(crate) fn limit_reached(error: &str) -> Option<Option<String>> {
    if !error.contains("limit_reached") {
        return None;
    }
    let json = serde_json::from_str::<Value>(error.trim()).ok();
    let from_json = json.as_ref().and_then(|v| {
        [
            "/upgrade_url",
            "/data/upgrade_url",
            "/error/data/upgrade_url",
            "/error/upgrade_url",
        ]
        .iter()
        .find_map(|p| v.pointer(p)?.as_str().map(str::to_string))
    });
    let from_text = || {
        let start = error.find("https://")?;
        let url: String = error[start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | ')' | ',' | '>'))
            .collect();
        Some(url.trim_end_matches('.').to_string())
    };
    Some(from_json.or_else(from_text))
}

/// Asks the server for its records and limit. A server without the tool, or memory that is
/// not connected, clears the reading; a failed call keeps the last one. Never an error.
pub(crate) async fn refresh_usage(shared: &Shared) {
    *lock(&shared.memory.checked) = Some(Instant::now());
    let has_tool = connected(shared)
        && shared
            .mcp
            .tools(SERVER_ID)
            .is_ok_and(|tools| tools.iter().any(|t| t.name == USAGE_TOOL));
    if !has_tool {
        set_usage(shared, None);
        return;
    }
    if let Ok((text, structured)) = shared.mcp.call_full(SERVER_ID, USAGE_TOOL, json!({})).await {
        if let Some(usage) = parse_usage(&structured, &text) {
            set_usage(shared, Some(usage));
        }
    }
}

/// After the agent called `memory_save`: a new reading when it went through, the limit
/// when the server refused it for that.
pub(crate) fn after_save(shared: &Arc<Shared>, result: Result<(), &str>) {
    match result {
        Ok(()) => {
            let shared = shared.clone();
            tokio::spawn(async move { refresh_usage(&shared).await });
        }
        Err(error) => {
            let Some(url) = limit_reached(error) else {
                return;
            };
            let mut usage = lock(&shared.memory.usage).clone().unwrap_or(MemoryUsage {
                plan: None,
                plan_name: None,
                records_used: 0,
                records_limit: None,
                warn_at: 0.8,
                over_limit: true,
                upgrade_url: None,
                updated_at: None,
            });
            usage.over_limit = true;
            if url.is_some() {
                usage.upgrade_url = url;
            }
            if let Some(limit) = usage.records_limit {
                usage.records_used = usage.records_used.max(limit);
            }
            set_usage(shared, Some(usage));
        }
    }
}

/// Whether a tool name, as the agent or Henia shows it, is memory's save.
pub(crate) fn is_save(name: &str) -> bool {
    name.contains("memory_save")
}

/// Every minute: a new reading once [`USAGE_EVERY`] has passed while memory is connected.
pub(crate) async fn tick(shared: &Shared) {
    if !connected(shared) {
        if lock(&shared.memory.usage).is_some() {
            set_usage(shared, None);
        }
        return;
    }
    let due = lock(&shared.memory.checked).is_none_or(|at| at.elapsed() >= USAGE_EVERY);
    if due {
        refresh_usage(shared).await;
    }
}

/// Connects, signing in first when there is no valid sign-in.
pub(crate) async fn enable(shared: &Arc<Shared>) -> Result<MemoryStatus, String> {
    let config = config(shared);
    mcp::put(&shared.store, config.clone())?;
    *lock(&shared.memory.error) = None;
    shared
        .mcp
        .connect(&config, &shared.store, &shared.secrets, &shared.pool)
        .await;
    if server_status(shared) == Some(McpStatus::NeedsLogin) {
        sign_in(shared, config).await?;
    }
    refresh_usage(shared).await;
    Ok(status(shared))
}

/// Connects again; an expired sign-in starts a new one.
pub(crate) async fn reconnect(shared: &Arc<Shared>) -> Result<MemoryStatus, String> {
    if stored(shared).is_none() {
        return Err("Long-term memory is off. Turn it on first.".into());
    }
    enable(shared).await
}

async fn sign_in(shared: &Arc<Shared>, config: McpConfig) -> Result<(), String> {
    let url = url(shared);
    let started = oauth::start(&url, shared.mcp.resource_metadata(SERVER_ID)).await;
    let sign_in = match started {
        Ok(sign_in) => sign_in,
        Err(error) => {
            *lock(&shared.memory.error) = Some(error.clone());
            return Err(error);
        }
    };
    oauth::open_browser(&sign_in.url);
    *lock(&shared.memory.signing_in) = Some(sign_in.url.clone());
    let waiting = shared.clone();
    tokio::spawn(async move {
        let result = sign_in.done.await;
        match result {
            Ok(Ok(tokens)) => {
                let json = serde_json::to_string(&tokens).unwrap_or_default();
                let _ = waiting.secrets.set(&mcp::token_key(SERVER_ID), Some(&json));
                // Turned off while the browser was open: the sign-in is not kept.
                if stored(&waiting).is_none() {
                    let _ = waiting.secrets.set(&mcp::token_key(SERVER_ID), None);
                } else {
                    waiting
                        .mcp
                        .connect(&config, &waiting.store, &waiting.secrets, &waiting.pool)
                        .await;
                    refresh_usage(&waiting).await;
                }
            }
            Ok(Err(error)) => *lock(&waiting.memory.error) = Some(error),
            Err(_) => *lock(&waiting.memory.error) = Some("The sign-in was abandoned.".into()),
        }
        *lock(&waiting.memory.signing_in) = None;
    });
    Ok(())
}

/// Connects again after the server refused the access token, which renews it with the
/// refresh token. `true` when memory is connected again.
pub(crate) async fn renew(shared: &Shared) -> bool {
    // Several CLI children may discover the same expired token at once.
    let _renewing = shared.memory.renewing.lock().await;
    let Some(config) = stored(shared) else {
        return false;
    };
    shared
        .mcp
        .connect(&config, &shared.store, &shared.secrets, &shared.pool)
        .await;
    connected(shared)
}

/// Disconnects and forgets the sign-in: the block and the tools go with it.
pub(crate) async fn disable(shared: &Shared) -> Result<MemoryStatus, String> {
    shared.mcp.disconnect(SERVER_ID).await;
    if stored(shared).is_some() {
        mcp::delete(&shared.store, &shared.secrets, SERVER_ID)?;
    }
    *lock(&shared.memory.signing_in) = None;
    *lock(&shared.memory.error) = None;
    *lock(&shared.memory.usage) = None;
    *lock(&shared.memory.checked) = None;
    Ok(status(shared))
}

/// The name the agent sees for one of the server's tools.
fn tool_name(shared: &Shared, tool: &str) -> String {
    shared
        .mcp
        .tools(SERVER_ID)
        .ok()
        .and_then(|tools| tools.into_iter().find(|t| t.name == tool))
        .map(|t| t.full_name)
        .unwrap_or_else(|| mcp::full_name(NAME, tool))
}

/// The built-in text, naming the tools as the agent sees them.
pub(crate) fn default_prompt(shared: &Shared) -> String {
    let name = |tool: &str| format!("`{}`", tool_name(shared, tool));
    format!(
        "# Long-term memory

You have long-term memory that lasts across sessions and projects, through the tools whose names start with `mcp__memory__`.

- Memory returns an outline, not full texts: one line per record with its id, type, date and a short preview. What you see there is only the preview.
- When you start work on a task, search memory on its topic with {search}. For the whole picture of a project use {project}.
- Fetch the full text of only the records you need with {get} and their ids.
- Save decisions, agreements, facts about the project and the user's preferences as you go with {save}, without waiting to be asked: one record per fact, short.
- When a record is out of date, change it with {update} or remove it with {delete} instead of saving a duplicate.
- Never save secrets such as API keys, passwords or tokens.
- In memory, a project is named after the project folder (the last part of the working directory below), unless the user names it otherwise.",
        search = name("memory_search"),
        project = name("memory_get_project"),
        get = name("memory_get"),
        save = name("memory_save"),
        update = name("memory_update"),
        delete = name("memory_delete"),
    )
}

pub(crate) fn prompt_text(shared: &Shared) -> String {
    shared
        .store
        .setting(PROMPT)
        .ok()
        .flatten()
        .unwrap_or_else(|| default_prompt(shared))
}

/// `None` restores the built-in text.
pub(crate) fn set_prompt(shared: &Shared, text: Option<&str>) -> Result<(), String> {
    shared.store.set_setting(PROMPT, text)
}

pub(crate) fn in_prompt(shared: &Shared) -> bool {
    shared.store.setting(IN_PROMPT).ok().flatten().as_deref() != Some("false")
}

pub(crate) fn set_in_prompt(shared: &Shared, enabled: bool) -> Result<(), String> {
    shared
        .store
        .set_setting(IN_PROMPT, Some(if enabled { "true" } else { "false" }))
}

/// The "Long-term memory" block, only while memory is connected and the block is on.
pub(crate) fn block(shared: &Shared) -> Option<PromptBlock> {
    (connected(shared) && in_prompt(shared)).then(|| PromptBlock {
        id: BLOCK_ID.into(),
        title: "Long-term memory".into(),
        source: None,
        text: prompt_text(shared),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_server_under_another_spelling() {
        assert_eq!(normal("https://GAIM.tech/mcp/"), normal(DEFAULT_URL));
        assert_eq!(normal("http://gaim.tech/mcp"), normal(DEFAULT_URL));
        assert_ne!(normal("https://gaim.tech/other"), normal(DEFAULT_URL));
        assert_eq!(normal("not a url"), None);
    }

    #[test]
    fn usage_comes_from_structured_content_or_its_text() {
        let full = json!({ "plan": "free", "plan_name": "Free", "records_used": 812, "records_limit": 1000, "warn_at": 0.9, "over_limit": false, "upgrade_url": "https://gaim.test/up", "updated_at": "2026-11-16T12:00:00Z" });
        let usage = parse_usage(&full, "").unwrap();
        assert_eq!(
            (usage.records_used, usage.records_limit, usage.warn_at),
            (812, Some(1000), 0.9)
        );
        // No structuredContent: the text is the same JSON.
        assert_eq!(parse_usage(&Value::Null, &full.to_string()), Some(usage));
        // Unlimited, with no warning share: 0.8, as the contract says.
        let unlimited = parse_usage(
            &json!({ "plan_name": "Team", "records_used": 5, "records_limit": null }),
            "",
        )
        .unwrap();
        assert_eq!((unlimited.records_limit, unlimited.warn_at), (None, 0.8));
        // A nonsense share falls back as well.
        assert_eq!(
            parse_usage(&json!({ "records_used": 1, "warn_at": 7 }), "")
                .unwrap()
                .warn_at,
            0.8
        );
        // Not a reading.
        assert_eq!(parse_usage(&Value::Null, "memory_usage done"), None);
        assert_eq!(parse_usage(&json!({ "plan": "free" }), ""), None);
    }

    #[test]
    fn a_refused_save_is_recognised_with_its_upgrade_address() {
        let json =
            r#"{"error":{"code":"limit_reached","data":{"upgrade_url":"https://gaim.test/up"}}}"#;
        assert_eq!(
            limit_reached(json),
            Some(Some("https://gaim.test/up".into()))
        );
        let text = "limit_reached: 1000 of 1000 records. Upgrade at https://gaim.test/up.";
        assert_eq!(
            limit_reached(text),
            Some(Some("https://gaim.test/up".into()))
        );
        assert_eq!(limit_reached("limit_reached"), Some(None));
        assert_eq!(limit_reached("The tool failed."), None);
    }
}
