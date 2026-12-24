//! Henia's own tools for external agents: an MCP server on 127.0.0.1 that a CLI agent
//! running over ACP gets in `mcpServers`, and a stdio relay to it for agents that take
//! only stdio servers (`henia --mcp-bridge`).
//!
//! Every session has a token of its own, made at random for this run of Henia and never
//! written anywhere. A call carries it and runs as that session: the questions, rules,
//! secret handling, cards and supervision are those of Henia's own engine
//! (`Session::bridge_call`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use axum::body::Bytes;
use axum::extract::{OriginalUri, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use base64::Engine as _;
use henia_protocol::ToolResult;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::lock;
use crate::mcp_protocol as protocol;

/// The server's name in the agent's tool names (`mcp__henia__…`, `mcp.henia.…`).
pub const SERVER_NAME: &str = "henia";
/// The argument that makes the Henia binary a stdio relay.
pub const PROXY_FLAG: &str = "--mcp-bridge";
/// The relay reads the address and the token from its environment, never from arguments.
pub const ENV_URL: &str = "HENIA_BRIDGE_URL";
pub const ENV_TOKEN: &str = "HENIA_BRIDGE_TOKEN";
const PATH: &str = "/mcp";
const MEMORY_PATH: &str = "/memory";

/// The tools an agent gets, and the Henia tool each one runs. Nothing else is reachable
/// through the bridge: no file tools or plain shell.
pub(crate) const TOOLS: [(&str, &str); 39] = [
    ("henia_ask_owner", crate::questions::NAME),
    ("henia_search_skills", crate::skills::SEARCH_SKILLS),
    ("henia_load_skill", crate::skills::LOAD_SKILL),
    ("henia_review_feedback", crate::review::FEEDBACK),
    ("henia_computer", crate::computer::NAME),
    ("henia_delegate", "delegate"),
    ("henia_sessions", "child_sessions"),
    ("henia_browser_navigate", "browser_navigate"),
    ("henia_browser_click", "browser_click"),
    ("henia_browser_type", "browser_type"),
    ("henia_browser_screenshot", "browser_screenshot"),
    ("henia_browser_read_text", "browser_read_text"),
    ("henia_app_open", "app_open"),
    ("henia_app_view", "app_view"),
    ("henia_app_act", "app_act"),
    ("henia_ui_check", "ui_check"),
    ("henia_wait_for", crate::wait::NAME),
    ("henia_my_budget", crate::budget::NAME),
    ("henia_merge_queue", crate::merge_queue::NAME),
    ("henia_schedule", "schedule"),
    ("henia_list_secrets", crate::vault::LIST),
    ("henia_run_with_secrets", "shell"),
    ("henia_serial", "serial"),
    ("henia_firmware", "firmware"),
    ("henia_camera", "camera"),
    ("henia_mqtt", "mqtt"),
    ("henia_devices", "devices"),
    ("henia_simulator", "simulator"),
    ("henia_visual_baseline", crate::visual::BASELINE),
    ("henia_visual_compare", crate::visual::COMPARE),
    ("henia_app_logs", crate::app_logs::NAME),
    ("henia_board_read", crate::board::READ),
    ("henia_board_post", crate::board::POST),
    ("henia_board_claim", crate::board::CLAIM),
    ("henia_board_release", crate::board::RELEASE),
    ("henia_footprint", "session_footprint"),
    ("henia_rehearse_delete", "rehearse_delete"),
    ("henia_promises", crate::promises::NAME),
    ("henia_where_is_my_change", crate::targets::NAME),
];

/// The tool that reaches the tools left out of the list.
pub(crate) const MORE: &str = "henia_more_tools";
/// What an agent's call of `MORE` that asks for a tool's parameters is taken for.
pub(crate) const DESCRIBE: &str = "describe_tool";

/// Tools not in the list an agent gets: few sessions use them and their definitions go into
/// the agent's context on every request. `MORE` describes and calls them, and a call by
/// their own name still works.
pub(crate) const UNLISTED: [&str; 21] = [
    "henia_computer",
    "henia_browser_navigate",
    "henia_browser_click",
    "henia_browser_type",
    "henia_browser_screenshot",
    "henia_browser_read_text",
    "henia_app_open",
    "henia_app_view",
    "henia_app_act",
    "henia_ui_check",
    "henia_visual_baseline",
    "henia_visual_compare",
    "henia_app_logs",
    "henia_serial",
    "henia_firmware",
    "henia_camera",
    "henia_mqtt",
    "henia_devices",
    "henia_simulator",
    "henia_rehearse_delete",
    "henia_where_is_my_change",
];

/// The tool and arguments a call of `MORE` stands for: `Ok(None)` when it asks for the
/// tool's description, `Err` when it names no tool of the bridge.
pub(crate) fn unwrap_more(arguments: &Value) -> Result<Option<(&'static str, Value)>, String> {
    let name = arguments["tool"].as_str().unwrap_or_default();
    let Some((tool, _)) = TOOLS.iter().find(|(n, _)| *n == name) else {
        return Err(format!("Give `tool`, one of: {}.", UNLISTED.join(", ")));
    };
    match &arguments["arguments"] {
        Value::Null => Ok(None),
        Value::Object(_) => Ok(Some((tool, arguments["arguments"].clone()))),
        _ => Err("`arguments` must be an object.".into()),
    }
}

/// The Henia tool behind a bridge tool name.
pub(crate) fn inner(name: &str) -> Option<&'static str> {
    TOOLS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, inner)| *inner)
}

/// The Henia tool an agent's report of a tool call is about, when it is a call of this
/// server. Its card becomes Henia's and the agent's own question about it is answered
/// without the user, so only fields the agent's adapter sets count, never text the model
/// writes: Claude's tool `name` (`mcp__henia__henia_x`), or Codex's MCP report (the
/// server and tool in its input, and the title it makes of them). A title alone is not
/// enough: Claude titles a shell call with the model's own description of it. Agents
/// that report MCP calls otherwise keep their own card and question.
pub(crate) fn agent_tool(name: &str, title: &str, raw_input: &Value) -> Option<&'static str> {
    let of = |tool: &str| {
        let claude = name == format!("mcp__{SERVER_NAME}__{tool}");
        let codex = raw_input["server"].as_str() == Some(SERVER_NAME)
            && raw_input["tool"].as_str() == Some(tool)
            && title == format!("mcp.{SERVER_NAME}.{tool}");
        claude || codex
    };
    if of(MORE) {
        // Only once the adapter's own fields named `MORE`: then the tool it stands for.
        return match unwrap_more(&outer_arguments(raw_input)) {
            Ok(Some((tool, _))) => inner(tool),
            Ok(None) => Some(DESCRIBE),
            Err(_) => None,
        };
    }
    TOOLS
        .iter()
        .find_map(|(tool, inner)| of(tool).then_some(*inner))
}

/// The arguments the agent gave the tool it called: Codex wraps them with the server name.
fn outer_arguments(raw_input: &Value) -> Value {
    if raw_input["server"].as_str() == Some(SERVER_NAME) && raw_input.get("arguments").is_some() {
        return raw_input["arguments"].clone();
    }
    raw_input.clone()
}

/// The arguments in an agent's report of a call, as Henia runs it: Codex wraps them with
/// the server name, and a call through `MORE` carries those of the tool it stands for.
pub(crate) fn agent_arguments(raw_input: &Value) -> Value {
    let outer = outer_arguments(raw_input);
    let through_more = match raw_input["server"].as_str() {
        Some(SERVER_NAME) => raw_input["tool"].as_str() == Some(MORE),
        _ => outer.as_object().is_some_and(|o| {
            o.contains_key("tool") && o.keys().all(|k| k == "tool" || k == "arguments")
        }),
    };
    match unwrap_more(&outer) {
        Ok(Some((_, arguments))) if through_more => arguments,
        _ => outer,
    }
}

fn digest(token: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn random_token() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// The server and the sessions' tokens. The server starts with the first agent session.
#[derive(Default)]
pub struct Bridge {
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    port: Option<u16>,
    /// The digest of a token to its session. Tokens themselves are only handed out.
    sessions: HashMap<String, String>,
    /// A session's token, the same for every start of its agent in this run.
    tokens: HashMap<String, String>,
    /// Calls in progress by session and request id, so the agent can cancel one.
    running: HashMap<String, CancellationToken>,
    /// The binary the stdio relay runs: this executable unless set for tests.
    exe: Option<PathBuf>,
    /// Tests: the stdio relay even for agents that take HTTP.
    stdio_only: bool,
}

impl Bridge {
    pub(crate) fn set_exe(&self, exe: PathBuf) {
        lock(&self.inner).exe = Some(exe);
    }

    pub(crate) fn set_stdio_only(&self, on: bool) {
        lock(&self.inner).stdio_only = on;
    }

    /// The server entry of `mcpServers` for a session's agent: remote for agents that take
    /// HTTP servers, else the stdio relay.
    pub(crate) async fn server_for(
        shared: &Arc<Shared>,
        session_id: &str,
        takes_http: bool,
    ) -> Result<Value, String> {
        let port = Self::start(shared).await?;
        let (token, exe, stdio_only) = {
            let mut inner = lock(&shared.bridge.inner);
            let token = match inner.tokens.get(session_id) {
                Some(token) => token.clone(),
                None => {
                    let token = random_token()?;
                    inner
                        .sessions
                        .insert(digest(&token), session_id.to_string());
                    inner.tokens.insert(session_id.to_string(), token.clone());
                    token
                }
            };
            (token, inner.exe.clone(), inner.stdio_only)
        };
        let url = format!("http://127.0.0.1:{port}{PATH}");
        if takes_http && !stdio_only {
            return Ok(json!({
                "type": "http",
                "name": SERVER_NAME,
                "url": url,
                "headers": [{ "name": "Authorization", "value": format!("Bearer {token}") }]
            }));
        }
        let exe = match exe {
            Some(exe) => exe,
            None => std::env::current_exe().map_err(|e| e.to_string())?,
        };
        Ok(json!({
            "name": SERVER_NAME,
            "command": exe.display().to_string(),
            "args": [PROXY_FLAG],
            "env": [
                { "name": ENV_URL, "value": url },
                { "name": ENV_TOKEN, "value": token }
            ]
        }))
    }

    /// Memory uses Henia's authenticated connection and token renewal, never a frozen
    /// copy of GAIM's access token in the external CLI's startup configuration.
    pub(crate) async fn memory_server_for(
        shared: &Arc<Shared>,
        session_id: &str,
        takes_http: bool,
    ) -> Result<Value, String> {
        let mut server = Self::server_for(shared, session_id, takes_http).await?;
        server["name"] = json!("memory");
        if let Some(url) = server["url"].as_str() {
            server["url"] = json!(url.trim_end_matches(PATH).to_string() + MEMORY_PATH);
        } else if let Some(env) = server["env"].as_array_mut() {
            for entry in env {
                if entry["name"] == ENV_URL {
                    let url = entry["value"]
                        .as_str()
                        .ok_or("Invalid memory bridge address.")?;
                    entry["value"] = json!(url.trim_end_matches(PATH).to_string() + MEMORY_PATH);
                }
            }
        }
        Ok(server)
    }

    async fn start(shared: &Arc<Shared>) -> Result<u16, String> {
        if let Some(port) = lock(&shared.bridge.inner).port {
            return Ok(port);
        }
        let listener = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        {
            let mut inner = lock(&shared.bridge.inner);
            // Two sessions may start at once: the first server stays.
            if let Some(port) = inner.port {
                return Ok(port);
            }
            inner.port = Some(port);
        }
        let listener = tokio::net::TcpListener::from_std(listener).map_err(|e| e.to_string())?;
        let router = Router::new()
            .route(PATH, post(handle).get(no_stream).delete(no_stream))
            .route(MEMORY_PATH, post(handle).get(no_stream).delete(no_stream))
            .with_state(Arc::downgrade(shared));
        tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });
        Ok(port)
    }

    fn session_of(&self, headers: &HeaderMap) -> Option<String> {
        let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
        let token = value.strip_prefix("Bearer ")?.trim();
        lock(&self.inner).sessions.get(&digest(token)).cloned()
    }
}

/// No server-sent stream: everything goes back as the answer to a POST.
async fn no_stream() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

/// Only pages and programs on this computer, with a valid token. A refusal is a plain
/// 403: a 401 would send some clients looking for a sign-in.
fn refused() -> Response {
    (StatusCode::FORBIDDEN, "Forbidden").into_response()
}

fn local_host(value: &str) -> bool {
    let host = value
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    let host = match host.rsplit_once(':') {
        Some((host, port)) if port.chars().all(|c| c.is_ascii_digit()) => host,
        _ => host,
    };
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

async fn handle(
    State(shared): State<Weak<Shared>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let memory = uri.path() == MEMORY_PATH;
    let Some(shared) = shared.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // A web page in a browser on this computer cannot reach the server by a rebound name.
    let header_ok = |name: header::HeaderName| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|v| v == "null" || local_host(v))
    };
    if !header_ok(header::HOST) || !header_ok(header::ORIGIN) {
        return refused();
    }
    let Some(session_id) = shared.bridge.session_of(&headers) else {
        return refused();
    };
    let Ok(message) = serde_json::from_slice::<Value>(&body) else {
        let error = json!({ "jsonrpc": "2.0", "id": null,
            "error": { "code": -32700, "message": "The body is not JSON." } });
        return (StatusCode::BAD_REQUEST, json_body(&error)).into_response();
    };
    // A notification has no answer and needs no headers: the same in both protocols.
    let notice = message.is_object() && message.get("id").is_none();
    if let Some(asked) = modern_version(&headers, &message).filter(|_| !notice) {
        return modern(&shared, &session_id, &asked, &headers, message, memory).await;
    }
    let answer = match message {
        Value::Array(batch) => {
            let mut answers = Vec::new();
            for message in batch {
                answers.extend(answer(&shared, &session_id, message, memory).await);
            }
            (!answers.is_empty()).then_some(Value::Array(answers))
        }
        message => answer(&shared, &session_id, message, memory).await,
    };
    match answer {
        Some(answer) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            json_body(&answer),
        )
            .into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

fn server_info() -> Value {
    json!({ "name": SERVER_NAME, "title": "Henia", "version": env!("CARGO_PKG_VERSION") })
}

/// The version a request without a handshake asks for; `None` for the older protocol.
/// Clients of both kinds may use the server at the same time.
fn modern_version(headers: &HeaderMap, message: &Value) -> Option<String> {
    if message["method"] == "initialize" {
        return None;
    }
    let header = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok());
    // Versions are dates, so later ones sort after.
    let named = message["params"]["_meta"][protocol::VERSION_KEY]
        .as_str()
        .or(header.filter(|v| *v >= protocol::MODERN))?;
    Some(named.to_string())
}

/// One request of the protocol without a handshake: it says everything about itself, and
/// what its headers repeat must match.
async fn modern(
    shared: &Arc<Shared>,
    session_id: &str,
    asked: &str,
    headers: &HeaderMap,
    message: Value,
    memory: bool,
) -> Response {
    let id = message.get("id").cloned().unwrap_or(Value::Null);
    let refuse = |status: StatusCode, code: i64, text: String, data: Value| {
        let mut error = json!({ "code": code, "message": text });
        if !data.is_null() {
            error["data"] = data;
        }
        let body = json!({ "jsonrpc": "2.0", "id": id, "error": error });
        let kind = [(header::CONTENT_TYPE, "application/json")];
        (status, kind, json_body(&body)).into_response()
    };
    let bad = StatusCode::BAD_REQUEST;
    let method = message["method"].as_str().unwrap_or_default();
    if !message.is_object() || method.is_empty() {
        return refuse(
            bad,
            -32600,
            "Send one request at a time.".into(),
            Value::Null,
        );
    }
    let header = |name: &str| {
        let value = headers.get(name).and_then(|v| v.to_str().ok());
        value.and_then(protocol::header_text)
    };
    let meta = &message["params"]["_meta"];
    let body_version = meta[protocol::VERSION_KEY].as_str();
    for (name, value) in [
        ("MCP-Protocol-Version", body_version),
        ("Mcp-Method", Some(method)),
        ("Mcp-Name", protocol::named(&message)),
    ] {
        let sent = header(name);
        // A name is asked for only where the body has one.
        if sent.as_deref() != value && (value.is_some() || name != "Mcp-Name") {
            let text = format!("Header mismatch: {name} does not match the body.");
            return refuse(bad, protocol::HEADER_MISMATCH, text, Value::Null);
        }
    }
    if asked != protocol::MODERN {
        let mut supported = vec![protocol::MODERN];
        supported.extend(protocol::LEGACY);
        return refuse(
            bad,
            protocol::UNSUPPORTED_VERSION,
            "Unsupported protocol version".into(),
            json!({ "supported": supported, "requested": asked }),
        );
    }
    if !meta[protocol::CAPABILITIES_KEY].is_object() {
        let text = format!("`_meta` has no {}.", protocol::CAPABILITIES_KEY);
        return refuse(bad, -32602, text, Value::Null);
    }
    if !["server/discover", "tools/list", "tools/call"].contains(&method) {
        let text = format!("Henia's tool server has no method {method}.");
        return refuse(StatusCode::NOT_FOUND, -32601, text, Value::Null);
    }
    let discover = method == "server/discover";
    let fresh = discover || method == "tools/list";
    let mut answer = if discover {
        let mut versions = vec![protocol::MODERN];
        versions.extend(protocol::LEGACY);
        json!({ "jsonrpc": "2.0", "id": id, "result": {
            "supportedVersions": versions, "capabilities": { "tools": {} } } })
    } else {
        answer(shared, session_id, message, memory)
            .await
            .unwrap_or_default()
    };
    if let Some(result) = answer.get_mut("result") {
        result["resultType"] = json!("complete");
        result["_meta"][protocol::SERVER_KEY] = server_info();
        if fresh {
            // The list follows the settings and the session: asked for anew each time.
            result["ttlMs"] = json!(0);
            result["cacheScope"] = json!("private");
        }
    }
    let kind = [(header::CONTENT_TYPE, "application/json")];
    (StatusCode::OK, kind, json_body(&answer)).into_response()
}

fn json_body(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// The answer to one JSON-RPC message; `None` for a notification or a response.
async fn answer(
    shared: &Arc<Shared>,
    session_id: &str,
    message: Value,
    memory: bool,
) -> Option<Value> {
    let method = message["method"].as_str().unwrap_or_default().to_string();
    let Some(id) = message.get("id").cloned() else {
        if method == "notifications/cancelled" {
            let key = format!("{session_id}:{memory}:{}", message["params"]["requestId"]);
            if let Some(token) = lock(&shared.bridge.inner).running.get(&key) {
                token.cancel();
            }
        }
        return None;
    };
    if method.is_empty() {
        return None;
    }
    let params = &message["params"];
    let result = match method.as_str() {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            let version = protocol::LEGACY
                .iter()
                .find(|v| **v == asked)
                .unwrap_or(&protocol::LEGACY[1]);
            Ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": server_info()
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" if memory => {
            let defs = shared.mcp.tool_defs();
            shared.mcp.tools(crate::memory::SERVER_ID).map(|tools| json!({"tools":tools.iter().filter_map(|tool| defs.iter().find(|d| d.name == tool.full_name).map(|def| json!({"name":tool.name,"description":tool.description,"inputSchema":def.parameters}))).collect::<Vec<_>>() })).map_err(|e| (-32603, e))
        }
        "tools/list" => shared
            .session(session_id)
            .map(|session| json!({ "tools": session.bridge_tools() }))
            .map_err(|e| (-32603, e)),
        "tools/call" => call(shared, session_id, &id, params, memory).await,
        other => Err((
            -32601,
            format!("Henia's tool server has no method {other}."),
        )),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => {
            json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
        }
    })
}

async fn call(
    shared: &Arc<Shared>,
    session_id: &str,
    id: &Value,
    params: &Value,
    memory: bool,
) -> Result<Value, (i64, String)> {
    let mut raw = params["name"].as_str().unwrap_or_default();
    let mut params = params.clone();
    if !memory && raw == MORE {
        let text = |text: String, error: bool| json!({ "content": [{ "type": "text", "text": text }], "isError": error });
        match unwrap_more(&params["arguments"]) {
            Ok(Some((tool, arguments))) => {
                raw = tool;
                params = json!({ "name": tool, "arguments": arguments });
            }
            Ok(None) => {
                let tool = params["arguments"]["tool"].as_str().unwrap_or_default();
                let session = shared.session(session_id).map_err(|e| (-32603, e))?;
                let described = session.bridge_describe(tool);
                return Ok(text(described, false));
            }
            Err(error) => return Ok(text(error, true)),
        }
    }
    let params = &params;
    let full = crate::mcp::full_name(crate::memory::SERVER_ID, raw);
    let name = if memory {
        format!("memory/{raw}")
    } else {
        raw.to_string()
    };
    let known = if memory {
        shared
            .mcp
            .find(&full)
            .is_some_and(|(server, _)| server == crate::memory::SERVER_ID)
    } else {
        inner(&name).is_some()
    };
    if !known {
        return Err((-32602, format!("Henia has no tool named {name}.")));
    }
    let arguments = match &params["arguments"] {
        Value::Null => json!({}),
        Value::Object(_) => params["arguments"].clone(),
        _ => return Err((-32602, "The arguments must be an object.".into())),
    };
    let session = shared.session(session_id).map_err(|e| (-32603, e))?;
    let key = format!("{session_id}:{memory}:{id}");
    let stop = CancellationToken::new();
    lock(&shared.bridge.inner)
        .running
        .insert(key.clone(), stop.clone());
    // The call goes on to its end even if the agent hangs up: a question it asked is
    // taken back and its card is closed. Hanging up stops it like a cancel.
    let _hung_up = stop.clone().drop_guard();
    let task = tokio::spawn({
        let stop = stop.clone();
        async move { session.bridge_call(&name, arguments, stop).await }
    });
    let outcome = task.await;
    lock(&shared.bridge.inner).running.remove(&key);
    let (result, is_error) = outcome.map_err(|e| (-32603, e.to_string()))?;
    Ok(mcp_result(&result, is_error))
}

/// A Henia result as MCP content: the text the model reads, and the screenshot of the
/// app, the camera shots or the simulated circuit as images where there are some.
pub(crate) fn mcp_result(result: &ToolResult, is_error: bool) -> Value {
    let mut content = Vec::new();
    let pictures: Vec<&str> = match result {
        ToolResult::Capture { shots, .. } => shots.iter().map(|s| s.path.as_str()).collect(),
        ToolResult::Simulator {
            screenshot: Some(shot),
            ..
        } => vec![shot.as_str()],
        _ => Vec::new(),
    };
    for path in pictures {
        if let Ok(bytes) = std::fs::read(path) {
            content.push(json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "mimeType": "image/png"
            }));
        }
    }
    if let ToolResult::AppView {
        frame_path: Some(path),
        ..
    } = result
    {
        if let Ok(bytes) = std::fs::read(path) {
            content.push(json!({
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                "mimeType": "image/png"
            }));
        }
    }
    content.push(json!({ "type": "text", "text": crate::agent::tool_result_text(result) }));
    json!({ "content": content, "isError": is_error })
}

// ---- The stdio relay ----

/// Relays stdio MCP to the bridge server: one JSON-RPC message per line in, the answers
/// out the same way. Ends when stdin closes, so it never outlives the agent.
pub async fn stdio_proxy() -> Result<(), String> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

    let url = std::env::var(ENV_URL).map_err(|_| format!("{ENV_URL} is not set."))?;
    let token = std::env::var(ENV_TOKEN).map_err(|_| format!("{ENV_TOKEN} is not set."))?;
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())?;
    let (out, mut lines) = tokio::sync::mpsc::unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = lines.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err()
                || stdout.write_all(b"\n").await.is_err()
                || stdout.flush().await.is_err()
            {
                break;
            }
        }
    });
    let mut stdin = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = stdin.next_line().await {
        let line = line.trim().to_string();
        if line.is_empty() {
            continue;
        }
        let (client, url, token, out) = (client.clone(), url.clone(), token.clone(), out.clone());
        // Calls run side by side: a long wait does not hold up the others.
        tokio::spawn(async move {
            let message = serde_json::from_str::<Value>(&line).unwrap_or_default();
            let id = message.get("method").and(message.get("id")).cloned();
            let mut request = client.post(&url);
            // On stdio a request without a handshake has no headers: they are made here.
            if !message["params"]["_meta"][protocol::VERSION_KEY].is_null() {
                for (name, value) in protocol::headers(&message) {
                    request = request.header(name, value);
                }
            }
            let sent = request
                .header("Authorization", format!("Bearer {token}"))
                .header("Content-Type", "application/json")
                .header("Accept", "application/json, text/event-stream")
                .body(line)
                .send()
                .await;
            let failure = |text: String| {
                id.as_ref().map(|id| {
                    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": text } })
                        .to_string()
                })
            };
            let replies = match sent {
                Ok(response) if response.status() == reqwest::StatusCode::ACCEPTED => Vec::new(),
                Ok(response) if response.status().is_success() => {
                    let stream = response
                        .headers()
                        .get("content-type")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.starts_with("text/event-stream"));
                    match response.text().await {
                        Ok(text) if stream => text
                            .lines()
                            .filter_map(|l| l.strip_prefix("data:"))
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty())
                            .collect(),
                        Ok(text) if !text.trim().is_empty() => vec![text.trim().to_string()],
                        Ok(_) => Vec::new(),
                        Err(error) => failure(error.to_string()).into_iter().collect(),
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    // A refusal of the newer protocol says why, and the agent acts on it.
                    let refusal: Value = serde_json::from_str(&body).unwrap_or_default();
                    if refusal["error"]["code"].is_i64() && id.is_some() {
                        vec![body]
                    } else {
                        failure(format!("Henia's tool server answered {status}."))
                            .into_iter()
                            .collect()
                    }
                }
                Err(_) => failure("Henia is not running.".into())
                    .into_iter()
                    .collect(),
            };
            for reply in replies {
                let _ = out.send(reply);
            }
        });
    }
    drop(out);
    // What is already answered still goes out; calls in progress end with the agent.
    let _ = tokio::time::timeout(std::time::Duration::from_millis(200), writer).await;
    Ok(())
}

/// The relay as a whole program: for a binary whose `main` has no runtime of its own.
pub fn run_stdio_proxy() -> i32 {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("henia: {error}");
            return 1;
        }
    };
    let code = match runtime.block_on(stdio_proxy()) {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("henia: {error}");
            1
        }
    };
    // Reading stdin may hold a thread; nothing else is left to wait for.
    runtime.shutdown_background();
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calls_of_this_server_are_known_by_what_the_adapter_sets() {
        let none = Value::Null;
        // Claude Code: the tool name.
        assert_eq!(
            agent_tool("mcp__henia__henia_wait_for", "anything", &none),
            Some("wait_for")
        );
        // Codex: its MCP report, the server and tool in the input and the title of them.
        let codex = json!({ "server": "henia", "tool": "henia_run_with_secrets", "arguments": { "command": "x" } });
        assert_eq!(
            agent_tool("", "mcp.henia.henia_run_with_secrets", &codex),
            Some("shell")
        );
        assert_eq!(agent_arguments(&codex), json!({ "command": "x" }));
        // Text the model writes is never enough: a shell call titled like a Henia tool,
        // a title without the report behind it, input that names the server alone.
        assert_eq!(
            agent_tool("Bash", "mcp__henia__henia_wait_for", &none),
            None
        );
        assert_eq!(agent_tool("x", "mcp.henia.henia_ui_check", &none), None);
        assert_eq!(agent_tool("", "Run tests", &codex), None);
        let other = json!({ "server": "henia", "tool": "henia_ui_check" });
        assert_eq!(agent_tool("", "mcp.henia.henia_wait_for", &other), None);
        // Another server's tool of the same name, or a tool Henia does not offer.
        assert_eq!(agent_tool("mcp__other__henia_wait_for", "", &none), None);
        assert_eq!(agent_tool("mcp__henia__shell", "", &none), None);
        assert_eq!(agent_tool("henia_app_view", "", &none), None);
    }

    #[test]
    fn calls_through_more_tools_stand_for_the_tool_they_name() {
        let args = json!({ "tool": "henia_serial", "arguments": { "action": "list" } });
        assert_eq!(
            agent_tool("mcp__henia__henia_more_tools", "", &args),
            Some("serial")
        );
        assert_eq!(agent_arguments(&args), json!({ "action": "list" }));
        let codex = json!({ "server": "henia", "tool": "henia_more_tools", "arguments": args });
        assert_eq!(
            agent_tool("", "mcp.henia.henia_more_tools", &codex),
            Some("serial")
        );
        assert_eq!(agent_arguments(&codex), json!({ "action": "list" }));
        let describe = json!({ "tool": "henia_serial" });
        assert_eq!(
            agent_tool("mcp__henia__henia_more_tools", "", &describe),
            Some(DESCRIBE)
        );
        // A name the bridge does not have, or only the model's own text: nothing.
        let unknown = json!({ "tool": "shell", "arguments": {} });
        assert_eq!(
            agent_tool("mcp__henia__henia_more_tools", "", &unknown),
            None
        );
        assert_eq!(
            agent_tool("Bash", "mcp__henia__henia_more_tools", &args),
            None
        );
        for name in UNLISTED {
            assert!(inner(name).is_some(), "{name}");
        }
    }

    #[test]
    fn an_app_view_goes_back_with_its_screenshot() {
        let dir = std::env::temp_dir().join(format!("henia-bridge-{}", crate::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let frame = dir.join("frame.png");
        std::fs::write(&frame, b"PNG fake").unwrap();
        let result = ToolResult::AppView {
            url: "http://127.0.0.1:5173/".into(),
            title: "App".into(),
            frame_path: Some(frame.display().to_string()),
            width: 1100,
            height: 720,
            theme: Default::default(),
            locale: None,
            click: None,
            outline: "button#save".into(),
            target: None,
        };
        let answer = mcp_result(&result, false);
        let content = answer["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["mimeType"], "image/png");
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(content[0]["data"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, b"PNG fake");
        assert_eq!(content[1]["type"], "text");
        assert!(content[1]["text"].as_str().unwrap().contains("button#save"));
        assert_eq!(answer["isError"], false);
        let _ = std::fs::remove_dir_all(dir);

        let text = mcp_result(&ToolResult::Text { text: "no".into() }, true);
        assert_eq!(text["content"].as_array().unwrap().len(), 1);
        assert_eq!(text["isError"], true);
    }

    #[test]
    fn only_local_hosts() {
        assert!(local_host("127.0.0.1:4100"));
        assert!(local_host("localhost"));
        assert!(local_host("http://localhost:3000"));
        assert!(local_host("[::1]:80"));
        assert!(!local_host("evil.example:4100"));
        assert!(!local_host("http://127.0.0.1.evil.example"));
    }
}
