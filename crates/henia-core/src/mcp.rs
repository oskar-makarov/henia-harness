//! A client for MCP servers over stdio, Streamable HTTP and the older SSE transport, and
//! the set of servers Henia's own engine uses.
//!
//! Secrets (environment variables of stdio servers, headers of HTTP ones, OAuth tokens)
//! live in the secret store and reach only the server: never the log, events or database.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use henia_protocol::{
    McpPrompt, McpPromptArgument, McpResource, McpServer, McpServerInput, McpStatus, McpTool,
    McpTransport,
};
use henia_provider::ToolDef;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Digest;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::acp::{Connection, Incoming};
use crate::agents::{Launch, SearchPath};
use crate::data::Secrets;
use crate::lock;
use crate::mcp_protocol as protocol;
use crate::oauth::{self, Tokens};
use crate::store::Store;

const KEY: &str = "mcp_servers";
/// The version asked for in the handshake of the older protocol.
const LEGACY_VERSION: &str = "2025-06-18";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);
/// How long a server may think about a question only the newer protocol has.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// A server as stored. Secret values are in the secret store under `secret_key`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    pub secret_names: Vec<String>,
    #[serde(default)]
    pub oauth: bool,
    #[serde(default)]
    pub imported_from: Option<String>,
}

pub fn secret_key(server_id: &str, name: &str) -> String {
    format!("mcp:{server_id}:{name}")
}

pub fn token_key(server_id: &str) -> String {
    format!("mcp:{server_id}:oauth")
}

/// An error from a server, telling an OAuth refusal apart.
#[derive(Debug)]
pub enum McpError {
    Unauthorized {
        resource_metadata: Option<String>,
    },
    /// The server answered with a JSON-RPC error.
    Rpc {
        code: i64,
        message: String,
        data: Value,
    },
    Failed(String),
}

impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unauthorized { .. } => write!(f, "The server needs you to sign in."),
            Self::Rpc { message, .. } | Self::Failed(message) => write!(f, "{message}"),
        }
    }
}

fn rpc_error(error: &Value) -> McpError {
    McpError::Rpc {
        code: error["code"].as_i64().unwrap_or(-32603),
        message: error["message"].as_str().unwrap_or("error").to_string(),
        data: error["data"].clone(),
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

/// HTTP transports: one POST per message, answers in the body (Streamable HTTP) or on the
/// open event stream (SSE).
struct Http {
    client: reqwest::Client,
    url: String,
    headers: Vec<(String, String)>,
    token: Mutex<Option<String>>,
    session: Mutex<Option<String>>,
    /// SSE only: where messages are posted, and answers waiting for their stream event.
    sse: Option<(String, Pending)>,
}

enum Link {
    Stdio(Arc<Connection>),
    Http(Arc<Http>),
}

pub struct Client {
    link: Link,
    next_id: AtomicU64,
    cancel: CancellationToken,
    /// The server speaks the protocol without a handshake.
    modern: bool,
}

/// What a server's answer to `server/discover` says about it.
enum Era {
    Modern,
    Legacy,
}

/// Only a known answer makes a server a modern one: older servers answer a method they do
/// not know in any way, or not at all.
fn era(answer: Result<Value, McpError>) -> Result<Era, McpError> {
    let versions = match &answer {
        Ok(result) => &result["supportedVersions"],
        Err(McpError::Rpc { code, data, .. }) if *code == protocol::UNSUPPORTED_VERSION => {
            &data["supported"]
        }
        Err(McpError::Rpc { code, .. })
            if [protocol::HEADER_MISMATCH, protocol::MISSING_CAPABILITY].contains(code) =>
        {
            return Err(answer.unwrap_err());
        }
        Err(McpError::Unauthorized { .. }) => return Err(answer.unwrap_err()),
        Err(_) => return Ok(Era::Legacy),
    };
    let Some(versions) = versions.as_array() else {
        return Ok(Era::Legacy);
    };
    if versions.iter().any(|v| v == protocol::MODERN) {
        return Ok(Era::Modern);
    }
    if versions
        .iter()
        .any(|v| protocol::LEGACY.iter().any(|known| v == known))
    {
        return Ok(Era::Legacy);
    }
    let list: Vec<&str> = versions.iter().filter_map(Value::as_str).collect();
    Err(McpError::Failed(format!(
        "The server speaks only versions of the protocol Henia does not know: {}.",
        list.join(", ")
    )))
}

impl Drop for Client {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Link::Stdio(conn) = &self.link {
            if !conn.closed.is_cancelled() {
                if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                    let conn = conn.clone();
                    runtime.spawn(async move {
                        conn.shutdown().await;
                    });
                }
            }
        }
    }
}

impl Client {
    pub async fn connect(
        config: &McpConfig,
        secrets: &[(String, String)],
        token: Option<String>,
        pool: &Arc<crate::pool::Pool>,
        cancel: &CancellationToken,
    ) -> Result<Self, McpError> {
        match Self::open(config, secrets, token.clone(), pool, cancel, true).await {
            // Some older servers end at a first message that is not the handshake.
            Ok(None) => Self::open(config, secrets, token, pool, cancel, false)
                .await?
                .ok_or_else(|| McpError::Failed("The server ended while starting.".into())),
            Ok(Some(client)) => Ok(client),
            Err(error) => Err(error),
        }
    }

    /// `None`: the server's process ended when it was asked what it speaks (`probe`).
    async fn open(
        config: &McpConfig,
        secrets: &[(String, String)],
        token: Option<String>,
        pool: &Arc<crate::pool::Pool>,
        cancel: &CancellationToken,
        probe: bool,
    ) -> Result<Option<Self>, McpError> {
        let cancel = cancel.child_token();
        let startup = cancel.clone().drop_guard();
        let link = match &config.transport {
            McpTransport::Stdio { command, args, cwd } => {
                let program = if PathBuf::from(command).is_absolute() {
                    PathBuf::from(command)
                } else {
                    SearchPath::system()
                        .find(command)
                        .ok_or_else(|| McpError::Failed(format!("`{command}` was not found.")))?
                };
                let launch = Launch {
                    name: config.name.clone(),
                    program,
                    args: args.clone(),
                    env: secrets.to_vec(),
                };
                let dir = cwd
                    .clone()
                    .map(PathBuf::from)
                    .or_else(dirs::home_dir)
                    .unwrap_or_default();
                let permit = pool
                    .acquire_resource(
                        &format!("mcp:{}", config.id),
                        crate::resource::Kind::Cli,
                        &cancel,
                    )
                    .await
                    .map_err(McpError::Failed)?;
                let (conn, incoming) = permit
                    .start(|| {
                        if cancel.is_cancelled() {
                            return Err("MCP connection cancelled before startup.".into());
                        }
                        Connection::spawn(&launch, &dir, henia_protocol::ProcessKind::Mcp)
                    })
                    .map_err(McpError::Failed)?;
                if let Some(pid) = conn.pid() {
                    permit.set_pid(pid);
                }
                conn.resource_lease(permit);
                tokio::spawn(answer_server_requests(conn.clone(), incoming));
                Link::Stdio(conn)
            }
            McpTransport::Http { url } => Link::Http(Arc::new(Http {
                client: reqwest::Client::new(),
                url: url.clone(),
                headers: secrets.to_vec(),
                token: Mutex::new(token),
                session: Mutex::new(None),
                sse: None,
            })),
            McpTransport::Sse { url } => Link::Http(open_sse(url, secrets, token, &cancel).await?),
        };
        let mut client = Self {
            link,
            next_id: AtomicU64::new(1),
            cancel: cancel.clone(),
            modern: false,
        };
        let probe = probe && !matches!(config.transport, McpTransport::Sse { .. });
        match client.greet(probe).await {
            Ok(Era::Modern) => client.modern = true,
            Ok(Era::Legacy) => client.notify("notifications/initialized").await,
            Err(error) => {
                let ended = matches!(&client.link, Link::Stdio(conn) if conn.closed.is_cancelled());
                client.shutdown().await;
                return if probe && ended { Ok(None) } else { Err(error) };
            }
        }
        if let Link::Stdio(conn) = &client.link {
            conn.resources_settled();
        }
        startup.disarm();
        Ok(Some(client))
    }

    /// Finds out what the server speaks. For the older protocol the handshake is done then.
    async fn greet(&self, probe: bool) -> Result<Era, McpError> {
        let handshake = async {
            let init = json!({
                "protocolVersion": LEGACY_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "henia", "version": env!("CARGO_PKG_VERSION") }
            });
            self.request("initialize", init).await.map(|_| Era::Legacy)
        };
        if !probe {
            return handshake.await;
        }
        let discover = async {
            let params = protocol::with_meta(json!({}));
            let answer = self.send_once("server/discover", params, &[], true).await;
            era(answer)
        };
        tokio::pin!(discover, handshake);
        let asked = tokio::select! {
            asked = &mut discover => Some(asked),
            _ = tokio::time::sleep(PROBE_TIMEOUT) => None,
            _ = self.cancel.cancelled() => return Err(McpError::Failed("MCP connection cancelled.".into())),
        };
        if let Some(asked) = asked {
            return match asked? {
                Era::Modern => Ok(Era::Modern),
                Era::Legacy => handshake.await,
            };
        }
        // Silent, or only slow to start: the handshake goes out too, and the first answer
        // that says something counts.
        tokio::select! {
            asked = &mut discover => match asked? {
                Era::Modern => Ok(Era::Modern),
                Era::Legacy => handshake.await,
            },
            done = &mut handshake => done,
        }
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        self.request_with(method, params, &[]).await
    }

    /// `headers` go with it over HTTP.
    async fn request_with(
        &self,
        method: &str,
        params: Value,
        headers: &[(String, String)],
    ) -> Result<Value, McpError> {
        tokio::select! {
            _ = self.cancel.cancelled() => Err(McpError::Failed("MCP connection cancelled.".into())),
            result = self.request_inner(method, params, headers) => result,
        }
    }

    async fn request_inner(
        &self,
        method: &str,
        params: Value,
        headers: &[(String, String)],
    ) -> Result<Value, McpError> {
        if !self.modern {
            return self.send_once(method, params, headers, false).await;
        }
        let params = protocol::with_meta(params);
        let mut retry = params.clone();
        for _ in 0..5 {
            let result = self.send_once(method, retry, headers, true).await?;
            match result["resultType"].as_str() {
                None | Some("complete") => return Ok(result),
                Some("input_required") => {}
                Some(other) => {
                    return Err(McpError::Failed(format!(
                        "The server gave a result of an unknown kind: {other}."
                    )))
                }
            }
            // Henia offers no input. Without a question the server only wants to be asked
            // again, with the state it gave.
            let asks = result["inputRequests"].as_object();
            if asks.is_some_and(|asks| !asks.is_empty()) {
                break;
            }
            retry = params.clone();
            if let Some(state) = result.get("requestState") {
                retry["requestState"] = state.clone();
            }
        }
        Err(McpError::Failed(
            "The server asks for input Henia does not offer.".into(),
        ))
    }

    async fn send_once(
        &self,
        method: &str,
        params: Value,
        headers: &[(String, String)],
        modern: bool,
    ) -> Result<Value, McpError> {
        match &self.link {
            Link::Stdio(conn) => {
                let answer = async {
                    match method {
                        "initialize" | "server/discover" => conn.request(method, params).await,
                        _ => conn.request_or_cancel(method, params).await,
                    }
                };
                let answer = tokio::time::timeout(REQUEST_TIMEOUT, answer)
                    .await
                    .map_err(|_| {
                        McpError::Failed(format!("The server did not answer {method} in time."))
                    })?;
                answer.map_err(|e| match e.code {
                    crate::acp::GONE => McpError::Failed(e.message),
                    code => McpError::Rpc {
                        code,
                        message: e.message,
                        data: e.data,
                    },
                })
            }
            Link::Http(http) => {
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                let message =
                    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
                let mut repeated = if modern {
                    protocol::headers(&message)
                } else {
                    Vec::new()
                };
                repeated.extend_from_slice(headers);
                let reply = http
                    .send(&message, Some(id), modern.then_some(&repeated[..]))
                    .await?;
                match reply.get("error").filter(|e| !e.is_null()) {
                    Some(error) => Err(rpc_error(error)),
                    None => Ok(reply.get("result").cloned().unwrap_or(Value::Null)),
                }
            }
        }
    }

    async fn notify(&self, method: &str) {
        match &self.link {
            Link::Stdio(conn) => conn.notify(method, json!({})),
            Link::Http(http) => {
                let message = json!({ "jsonrpc": "2.0", "method": method });
                tokio::select! {
                    _ = self.cancel.cancelled() => {},
                    _ = http.send(&message, None, None) => {},
                }
            }
        }
    }

    /// Every page of a `*/list` method.
    async fn list(&self, method: &str, field: &str) -> Vec<Value> {
        let mut items = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let params = match &cursor {
                Some(cursor) => json!({ "cursor": cursor }),
                None => json!({}),
            };
            let Ok(page) = self.request(method, params).await else {
                break;
            };
            items.extend(page[field].as_array().cloned().unwrap_or_default());
            cursor = page["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                break;
            }
        }
        items
    }

    pub async fn shutdown(&self) {
        self.cancel.cancel();
        if let Link::Stdio(conn) = &self.link {
            conn.shutdown().await;
        }
    }
}

/// Servers may ask the client things; Henia offers no roots, sampling or elicitation.
async fn answer_server_requests(
    conn: Arc<Connection>,
    mut incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
) {
    while let Some(message) = incoming.recv().await {
        if let Incoming::Request { id, method, .. } = message {
            let result = match method.as_str() {
                "ping" => Ok(json!({})),
                "roots/list" => Ok(json!({ "roots": [] })),
                _ => Err(crate::acp::RpcError {
                    code: -32601,
                    message: format!("Henia does not support {method}."),
                    data: Value::Null,
                }),
            };
            conn.respond(id, result);
        }
    }
}

impl Http {
    /// `modern`: the headers of the protocol without a handshake, which has no sessions.
    fn request(&self, url: &str, modern: Option<&[(String, String)]>) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(url)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .timeout(REQUEST_TIMEOUT);
        match modern {
            Some(headers) => {
                for (name, value) in headers {
                    request = request.header(name.as_str(), value.as_str());
                }
            }
            None => request = request.header("mcp-protocol-version", LEGACY_VERSION),
        }
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        if let Some(token) = lock(&self.token).clone() {
            request = request.bearer_auth(token);
        }
        if let Some(session) = lock(&self.session).clone().filter(|_| modern.is_none()) {
            request = request.header("mcp-session-id", session);
        }
        request
    }

    /// Posts one message. For a request, returns the answer with the same id.
    async fn send(
        &self,
        message: &Value,
        id: Option<u64>,
        modern: Option<&[(String, String)]>,
    ) -> Result<Value, McpError> {
        let (url, pending) = match &self.sse {
            Some((url, pending)) => (url.clone(), Some(pending.clone())),
            None => (self.url.clone(), None),
        };
        let waiting = match (&pending, id) {
            (Some(pending), Some(id)) => {
                let (tx, rx) = oneshot::channel();
                lock(pending).insert(id, tx);
                Some(rx)
            }
            _ => None,
        };
        let request = self.request(&url, modern).json(message);
        let response = request.send().await.map_err(|e| {
            McpError::Failed(format!("Cannot reach the server: {}", e.without_url()))
        })?;
        if response.status().as_u16() == 401 {
            return Err(unauthorized(response.headers()));
        }
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            // The newer protocol answers refusals with an error status and a JSON-RPC error.
            let refusal: Value = serde_json::from_str(&body).unwrap_or_default();
            if modern.is_some() && refusal["error"]["code"].is_i64() {
                return Err(rpc_error(&refusal["error"]));
            }
            return Err(McpError::Failed(format!(
                "The server answered HTTP {status}: {}",
                body.chars().take(300).collect::<String>()
            )));
        }
        if let Some(session) = response
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .filter(|_| modern.is_none())
        {
            *lock(&self.session) = Some(session.to_string());
        }
        let Some(id) = id else { return Ok(Value::Null) };
        if let Some(rx) = waiting {
            // SSE: the answer comes on the event stream.
            return tokio::time::timeout(REQUEST_TIMEOUT, rx)
                .await
                .map_err(|_| McpError::Failed("The server did not answer in time.".into()))?
                .map_err(|_| McpError::Failed("The server closed its event stream.".into()));
        }
        let is_stream = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("text/event-stream"));
        if !is_stream {
            return response.json().await.map_err(|e| {
                McpError::Failed(format!("The answer is not JSON: {}", e.without_url()))
            });
        }
        let mut events = SseReader::default();
        let mut body = response.bytes_stream();
        while let Some(chunk) = body.next().await {
            let chunk =
                chunk.map_err(|_| McpError::Failed("The answer stream was cut off.".into()))?;
            for (_, data) in events.feed(&chunk) {
                if let Ok(message) = serde_json::from_str::<Value>(&data) {
                    if message["id"].as_u64() == Some(id) && message.get("method").is_none() {
                        return Ok(message);
                    }
                }
            }
        }
        Err(McpError::Failed(
            "The answer stream ended without an answer.".into(),
        ))
    }
}

fn unauthorized(headers: &reqwest::header::HeaderMap) -> McpError {
    let resource_metadata = headers
        .get("www-authenticate")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            let start = v.find("resource_metadata=\"")? + "resource_metadata=\"".len();
            let end = v[start..].find('"')?;
            Some(v[start..start + end].to_string())
        });
    McpError::Unauthorized { resource_metadata }
}

/// Splits a server-sent event stream into `(event, data)` pairs.
#[derive(Default)]
struct SseReader {
    /// Bytes of the line being read: a chunk boundary may cut a character in two, so a
    /// line is decoded only when it is whole.
    buffer: Vec<u8>,
    event: String,
    data: Vec<String>,
}

impl SseReader {
    fn feed(&mut self, bytes: &[u8]) -> Vec<(String, String)> {
        self.buffer.extend_from_slice(bytes);
        let mut events = Vec::new();
        while let Some(end) = self.buffer.iter().position(|b| *b == b'\n') {
            let raw: Vec<u8> = self.buffer.drain(..=end).collect();
            let line = String::from_utf8_lossy(&raw);
            let line = line.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                if !self.data.is_empty() {
                    let event = std::mem::take(&mut self.event);
                    events.push((
                        if event.is_empty() {
                            "message".into()
                        } else {
                            event
                        },
                        self.data.join("\n"),
                    ));
                    self.data.clear();
                }
            } else if let Some(value) = line.strip_prefix("event:") {
                self.event = value.trim().to_string();
            } else if let Some(value) = line.strip_prefix("data:") {
                self.data
                    .push(value.strip_prefix(' ').unwrap_or(value).to_string());
            }
        }
        events
    }
}

/// The older SSE transport: a GET stream that first names the address to post to, then
/// carries every answer.
async fn open_sse(
    url: &str,
    secrets: &[(String, String)],
    token: Option<String>,
    cancel: &CancellationToken,
) -> Result<Arc<Http>, McpError> {
    let client = reqwest::Client::new();
    let mut request = client.get(url).header("accept", "text/event-stream");
    for (name, value) in secrets {
        request = request.header(name.as_str(), value.as_str());
    }
    if let Some(token) = &token {
        request = request.bearer_auth(token);
    }
    let response = tokio::select! {
        _ = cancel.cancelled() => return Err(McpError::Failed("MCP connection cancelled.".into())),
        response = request.send() => response,
    }
    .map_err(|e| McpError::Failed(format!("Cannot reach the server: {}", e.without_url())))?;
    if response.status().as_u16() == 401 {
        return Err(unauthorized(response.headers()));
    }
    if !response.status().is_success() {
        return Err(McpError::Failed(format!(
            "The server answered HTTP {}.",
            response.status().as_u16()
        )));
    }
    let pending: Pending = Arc::default();
    let (endpoint_tx, endpoint_rx) = oneshot::channel::<String>();
    let routes = pending.clone();
    let base =
        reqwest::Url::parse(url).map_err(|e| McpError::Failed(format!("Bad address: {e}")))?;
    let stream_cancel = cancel.clone();
    tokio::spawn(async move {
        let mut endpoint_tx = Some(endpoint_tx);
        let mut events = SseReader::default();
        let mut body = response.bytes_stream();
        loop {
            let chunk = tokio::select! {
                _ = stream_cancel.cancelled() => break,
                chunk = body.next() => chunk,
            };
            let Some(Ok(chunk)) = chunk else { break };
            for (event, data) in events.feed(&chunk) {
                if event == "endpoint" {
                    if let (Some(tx), Ok(joined)) = (endpoint_tx.take(), base.join(data.trim())) {
                        let _ = tx.send(joined.to_string());
                    }
                    continue;
                }
                let Ok(message) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                if let Some(id) = message["id"].as_u64() {
                    if let Some(answer) = lock(&routes).remove(&id) {
                        let _ = answer.send(message);
                    }
                }
            }
        }
        // The stream ended: requests still waiting get an error.
        lock(&routes).clear();
    });
    let post_url = tokio::select! {
        _ = cancel.cancelled() => return Err(McpError::Failed("MCP connection cancelled.".into())),
        result = tokio::time::timeout(Duration::from_secs(30), endpoint_rx) => result,
    }
    .map_err(|_| McpError::Failed("The server sent no endpoint event.".into()))?
    .map_err(|_| McpError::Failed("The server closed the event stream.".into()))?;
    Ok(Arc::new(Http {
        client,
        url: url.into(),
        headers: secrets.to_vec(),
        token: Mutex::new(token),
        session: Mutex::new(None),
        sse: Some((post_url, pending)),
    }))
}

/// A connected server and what it offers.
struct Live {
    client: Client,
    tools: Vec<(McpTool, Value)>,
    resources: u32,
    prompts: u32,
}

struct State {
    status: McpStatus,
    error: Option<String>,
    live: Option<Arc<Live>>,
    resource_metadata: Option<String>,
}

/// The configured servers and their connections.
#[derive(Default)]
pub struct Mcp {
    states: Mutex<HashMap<String, State>>,
    cancels: Mutex<HashMap<String, CancellationToken>>,
    closed: CancellationToken,
}

pub fn configs(store: &Store) -> Vec<McpConfig> {
    store.json_setting(KEY).ok().flatten().unwrap_or_default()
}

fn save_configs(store: &Store, configs: &[McpConfig]) -> Result<(), String> {
    store.set_json_setting(KEY, &configs)
}

/// Adds or replaces a server as it is, for built-in servers.
pub(crate) fn put(store: &Store, config: McpConfig) -> Result<(), String> {
    let mut configs = configs(store);
    configs.retain(|c| c.id != config.id);
    configs.push(config);
    save_configs(store, &configs)
}

/// A server name as part of a tool name: letters, digits and underscores.
fn slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    slug.trim_matches('_').to_string()
}

pub fn full_name(server: &str, tool: &str) -> String {
    let name = format!("mcp__{}__{}", slug(server), tool);
    // Providers accept tool names of 64 characters at most.
    name.chars().take(64).collect()
}

/// A name no other tool has: a short hash of the server and tool is added when the plain
/// name is taken or was cut short.
fn unique_name(server_id: &str, server: &str, tool: &str, taken: &[String]) -> String {
    let plain = full_name(server, tool);
    let cut = format!("mcp__{}__{}", slug(server), tool).chars().count() > 64;
    if !cut && !taken.contains(&plain) {
        return plain;
    }
    let digest = sha2::Sha256::digest(format!("{server_id}\n{tool}").as_bytes());
    let hash: String = digest.iter().take(3).map(|b| format!("{b:02x}")).collect();
    let head: String = plain.chars().take(64 - 7).collect();
    format!("{head}_{hash}")
}

/// The text of an "always allow" rule for one tool of one server. Rules name the server
/// by id, so a later server with the same name does not inherit them.
pub fn rule_name(server_id: &str, tool: &str) -> String {
    format!("mcp:{server_id}:{tool}")
}

impl Mcp {
    pub fn info(&self, config: &McpConfig, secrets: &Secrets) -> McpServer {
        let states = lock(&self.states);
        let state = states.get(&config.id);
        let live = state.and_then(|s| s.live.clone());
        McpServer {
            id: config.id.clone(),
            name: config.name.clone(),
            enabled: config.enabled,
            transport: config.transport.clone(),
            secret_names: config.secret_names.clone(),
            status: match state {
                _ if !config.enabled => McpStatus::Disabled,
                Some(state) => state.status,
                None => McpStatus::Connecting,
            },
            error: state.and_then(|s| s.error.clone()),
            oauth: config.oauth,
            signed_in: secrets.get(&token_key(&config.id)).is_some(),
            tools: live.as_ref().map_or(0, |l| l.tools.len() as u32),
            resources: live.as_ref().map_or(0, |l| l.resources),
            prompts: live.as_ref().map_or(0, |l| l.prompts),
            imported_from: config.imported_from.clone(),
        }
    }

    fn set_state(
        &self,
        id: &str,
        status: McpStatus,
        error: Option<String>,
        live: Option<Arc<Live>>,
    ) {
        let mut states = lock(&self.states);
        let resource_metadata = states.get(id).and_then(|s| s.resource_metadata.clone());
        states.insert(
            id.to_string(),
            State {
                status,
                error,
                live,
                resource_metadata,
            },
        );
    }

    pub fn resource_metadata(&self, id: &str) -> Option<String> {
        lock(&self.states)
            .get(id)
            .and_then(|s| s.resource_metadata.clone())
    }

    /// Connects (or reconnects) a server and reads what it offers.
    pub async fn connect(
        &self,
        config: &McpConfig,
        store: &Store,
        secrets: &Secrets,
        pool: &Arc<crate::pool::Pool>,
    ) {
        let cancel = CancellationToken::new();
        {
            let mut cancels = lock(&self.cancels);
            if self.closed.is_cancelled() {
                return;
            }
            if let Some(old) = cancels.insert(config.id.clone(), cancel.clone()) {
                old.cancel();
            }
        }
        if let Some(old) = self.take_live(&config.id) {
            old.client.shutdown().await;
        }
        if cancel.is_cancelled() {
            return;
        }
        if !config.enabled {
            self.set_state(&config.id, McpStatus::Disabled, None, None);
            return;
        }
        {
            let _generation = lock(&self.cancels);
            if cancel.is_cancelled() {
                return;
            }
            self.set_state(&config.id, McpStatus::Connecting, None, None);
        }
        let values: Vec<(String, String)> = config
            .secret_names
            .iter()
            .filter_map(|name| Some((name.clone(), secrets.get(&secret_key(&config.id, name))?)))
            .collect();
        let mut tokens = load_tokens(secrets, &config.id);
        let mut attempt = Client::connect(
            config,
            &values,
            tokens.as_ref().map(|t| t.access_token.clone()),
            pool,
            &cancel,
        )
        .await;
        // An expired sign-in is renewed once with its refresh token.
        if let (Err(McpError::Unauthorized { .. }), Some(old)) = (&attempt, &tokens) {
            if let Ok(renewed) = oauth::refresh(old).await {
                let _ = secrets.set(
                    &token_key(&config.id),
                    Some(&serde_json::to_string(&renewed).unwrap_or_default()),
                );
                attempt = Client::connect(
                    config,
                    &values,
                    Some(renewed.access_token.clone()),
                    pool,
                    &cancel,
                )
                .await;
                tokens = Some(renewed);
            }
        }
        let _ = tokens;
        if cancel.is_cancelled() {
            return;
        }
        match attempt {
            Ok(client) => {
                let mut taken: Vec<String> = {
                    let states = lock(&self.states);
                    states
                        .iter()
                        .filter(|(id, _)| **id != config.id)
                        .filter_map(|(_, s)| s.live.clone())
                        .flat_map(|live| {
                            live.tools
                                .iter()
                                .map(|(t, _)| t.full_name.clone())
                                .collect::<Vec<_>>()
                        })
                        .collect()
                };
                let remote = client.modern && matches!(client.link, Link::Http(_));
                let tools = client
                    .list("tools/list", "tools")
                    .await
                    .into_iter()
                    .filter_map(|tool| {
                        let name = tool["name"].as_str()?.to_string();
                        let mut schema = tool["inputSchema"].clone();
                        if !schema.is_object() {
                            schema = json!({ "type": "object" });
                        }
                        // A tool whose parameters cannot go into the headers they are marked
                        // for is left out; the others stay usable.
                        if remote {
                            if let Err(error) = protocol::param_headers(&schema) {
                                eprintln!("henia-core: the MCP tool {name} is left out: {error}");
                                return None;
                            }
                        }
                        let unique = unique_name(&config.id, &config.name, &name, &taken);
                        taken.push(unique.clone());
                        Some((
                            McpTool {
                                full_name: unique,
                                description: tool["description"]
                                    .as_str()
                                    .unwrap_or_default()
                                    .to_string(),
                                read_only: tool["annotations"]["readOnlyHint"].as_bool()
                                    == Some(true),
                                name,
                            },
                            schema,
                        ))
                    })
                    .collect();
                let resources = client.list("resources/list", "resources").await.len() as u32;
                let prompts = client.list("prompts/list", "prompts").await.len() as u32;
                let live = Live {
                    client,
                    tools,
                    resources,
                    prompts,
                };
                let _generation = lock(&self.cancels);
                if cancel.is_cancelled() {
                    return;
                }
                self.set_state(&config.id, McpStatus::Connected, None, Some(Arc::new(live)));
            }
            Err(McpError::Unauthorized { resource_metadata }) => {
                let mut configs = configs(store);
                if let Some(stored) = configs.iter_mut().find(|c| c.id == config.id) {
                    if !stored.oauth {
                        stored.oauth = true;
                        let _ = save_configs(store, &configs);
                    }
                }
                self.set_state(
                    &config.id,
                    McpStatus::NeedsLogin,
                    Some("Sign in to use this server.".into()),
                    None,
                );
                if let Some(state) = lock(&self.states).get_mut(&config.id) {
                    state.resource_metadata = resource_metadata;
                }
            }
            Err(error) => {
                let error = Some(error.to_string());
                self.set_state(&config.id, McpStatus::Failed, error, None)
            }
        }
    }

    fn take_live(&self, id: &str) -> Option<Arc<Live>> {
        lock(&self.states).get_mut(id).and_then(|s| s.live.take())
    }

    fn live(&self, id: &str) -> Result<Arc<Live>, String> {
        lock(&self.states)
            .get(id)
            .and_then(|s| s.live.clone())
            .ok_or_else(|| "This server is not connected.".to_string())
    }

    pub async fn disconnect(&self, id: &str) {
        if let Some(cancel) = lock(&self.cancels).remove(id) {
            cancel.cancel();
        }
        if let Some(live) = self.take_live(id) {
            live.client.shutdown().await;
        }
        lock(&self.states).remove(id);
    }

    pub(crate) async fn shutdown(&self) {
        {
            let mut cancels = lock(&self.cancels);
            self.closed.cancel();
            for (_, cancel) in cancels.drain() {
                cancel.cancel();
            }
        }
        let live: Vec<_> = lock(&self.states)
            .drain()
            .filter_map(|(_, state)| state.live)
            .collect();
        futures_util::future::join_all(live.iter().map(|live| live.client.shutdown())).await;
    }

    pub fn tools(&self, id: &str) -> Result<Vec<McpTool>, String> {
        Ok(self
            .live(id)?
            .tools
            .iter()
            .map(|(tool, _)| tool.clone())
            .collect())
    }

    /// Tool definitions of every connected server, for a chat request.
    pub fn tool_defs(&self) -> Vec<ToolDef> {
        let states = lock(&self.states);
        states
            .values()
            .filter_map(|s| s.live.clone())
            .flat_map(|live| {
                live.tools
                    .iter()
                    .map(|(tool, schema)| ToolDef {
                        name: tool.full_name.clone(),
                        description: tool.description.clone(),
                        parameters: schema.clone(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The server and tool behind a name the model used.
    pub fn find(&self, full_name: &str) -> Option<(String, McpTool)> {
        let states = lock(&self.states);
        states.iter().find_map(|(id, state)| {
            let live = state.live.as_ref()?;
            live.tools
                .iter()
                .find(|(tool, _)| tool.full_name == full_name)
                .map(|(tool, _)| (id.clone(), tool.clone()))
        })
    }

    pub async fn call(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<String, String> {
        self.call_full(server_id, tool, arguments)
            .await
            .map(|(text, _)| text)
    }

    /// A call that also returns the tool's `structuredContent` (`Null` when it sends none).
    pub async fn call_full(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<(String, Value), String> {
        self.call_media(server_id, tool, arguments)
            .await
            .map(|(text, result)| (text, result["structuredContent"].clone()))
    }

    /// Keeps content resources intact for bounded media detection by the agent.
    pub async fn call_media(
        &self,
        server_id: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<(String, Value), String> {
        let live = self.live(server_id)?;
        let schema = live.tools.iter().find(|(t, _)| t.name == tool);
        let marked = schema
            .and_then(|(_, schema)| protocol::param_headers(schema).ok())
            .unwrap_or_default();
        let headers = protocol::argument_headers(&marked, &arguments);
        let params = json!({ "name": tool, "arguments": arguments });
        let result = live
            .client
            .request_with("tools/call", params, &headers)
            .await
            .map_err(|e| e.to_string())?;
        let text = content_text(&result["content"]);
        if result["isError"].as_bool() == Some(true) {
            return Err(if text.is_empty() {
                "The tool failed.".into()
            } else {
                text
            });
        }
        Ok((text, result))
    }

    pub async fn resources(&self, server_id: &str) -> Result<Vec<McpResource>, String> {
        let live = self.live(server_id)?;
        Ok(live
            .client
            .list("resources/list", "resources")
            .await
            .iter()
            .filter_map(|r| {
                Some(McpResource {
                    uri: r["uri"].as_str()?.to_string(),
                    name: r["name"].as_str().unwrap_or_default().to_string(),
                    description: r["description"].as_str().map(str::to_string),
                    mime_type: r["mimeType"].as_str().map(str::to_string),
                })
            })
            .collect())
    }

    pub async fn read_resource(&self, server_id: &str, uri: &str) -> Result<String, String> {
        let live = self.live(server_id)?;
        let result = live
            .client
            .request("resources/read", json!({ "uri": uri }))
            .await
            .map_err(|e| e.to_string())?;
        let parts: Vec<String> = result["contents"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .map(|c| match c["text"].as_str() {
                        Some(text) => text.to_string(),
                        None => format!("[binary {}]", c["mimeType"].as_str().unwrap_or("content")),
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(parts.join("\n"))
    }

    pub async fn prompts(&self, server_id: &str) -> Result<Vec<McpPrompt>, String> {
        let live = self.live(server_id)?;
        Ok(live
            .client
            .list("prompts/list", "prompts")
            .await
            .iter()
            .filter_map(|p| {
                Some(McpPrompt {
                    name: p["name"].as_str()?.to_string(),
                    description: p["description"].as_str().map(str::to_string),
                    arguments: p["arguments"]
                        .as_array()
                        .map(|args| {
                            args.iter()
                                .filter_map(|a| {
                                    Some(McpPromptArgument {
                                        name: a["name"].as_str()?.to_string(),
                                        description: a["description"].as_str().map(str::to_string),
                                        required: a["required"].as_bool().unwrap_or(false),
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                })
            })
            .collect())
    }

    pub async fn prompt(
        &self,
        server_id: &str,
        name: &str,
        arguments: &[(String, String)],
    ) -> Result<String, String> {
        let live = self.live(server_id)?;
        let args: serde_json::Map<String, Value> = arguments
            .iter()
            .map(|(k, v)| (k.clone(), Value::String(v.clone())))
            .collect();
        let result = live
            .client
            .request("prompts/get", json!({ "name": name, "arguments": args }))
            .await
            .map_err(|e| e.to_string())?;
        let messages: Vec<String> = result["messages"]
            .as_array()
            .map(|messages| {
                messages
                    .iter()
                    .map(|m| content_text(&Value::Array(vec![m["content"].clone()])))
                    .collect()
            })
            .unwrap_or_default();
        Ok(messages.join("\n\n"))
    }
}

pub fn load_tokens(secrets: &Secrets, server_id: &str) -> Option<Tokens> {
    serde_json::from_str(&secrets.get(&token_key(server_id))?).ok()
}

/// The readable text of MCP content blocks.
fn content_text(content: &Value) -> String {
    let parts: Vec<String> = content
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| match item["type"].as_str() {
                    Some("text") => item["text"].as_str().unwrap_or_default().to_string(),
                    Some("image") => {
                        format!("[image {}]", item["mimeType"].as_str().unwrap_or_default())
                    }
                    Some("audio") => {
                        format!("[audio {}]", item["mimeType"].as_str().unwrap_or_default())
                    }
                    Some("resource") => item["resource"]["text"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| {
                            format!(
                                "[resource {}]",
                                item["resource"]["uri"].as_str().unwrap_or_default()
                            )
                        }),
                    Some("resource_link") => {
                        format!("[{}]", item["uri"].as_str().unwrap_or_default())
                    }
                    _ => item.to_string(),
                })
                .collect()
        })
        .unwrap_or_default();
    parts.join("\n")
}

/// Stores a server from the protocol, with its secrets. Returns the stored config.
pub fn save(store: &Store, secrets: &Secrets, input: McpServerInput) -> Result<McpConfig, String> {
    if input.name.trim().is_empty() {
        return Err("An MCP server needs a name.".into());
    }
    let mut configs = configs(store);
    let id = input.id.clone().unwrap_or_else(crate::new_id);
    let existing = configs.iter().find(|c| c.id == id).cloned();
    if (input.id.is_some() && existing.is_none()) || id == crate::memory::SERVER_ID {
        return Err("This MCP server does not exist.".into());
    }
    if let McpTransport::Http { url } | McpTransport::Sse { url } = &input.transport {
        if crate::memory::is_memory_url(store, url) {
            return Err(
                "This is Henia's long-term memory (GAIM). It is built in: turn it on under Memory instead of adding it here."
                    .into(),
            );
        }
    }
    let names: Vec<String> = input
        .secrets
        .iter()
        .map(|s| s.name.trim().to_string())
        .filter(|n| !n.is_empty())
        .collect();
    for secret in &input.secrets {
        if let Some(value) = &secret.value {
            secrets.set(&secret_key(&id, secret.name.trim()), Some(value))?;
        }
    }
    if let Some(old) = &existing {
        for name in old.secret_names.iter().filter(|n| !names.contains(n)) {
            secrets.set(&secret_key(&id, name), None)?;
        }
    }
    let config = McpConfig {
        id: id.clone(),
        name: input.name.trim().to_string(),
        enabled: input.enabled,
        transport: input.transport,
        secret_names: names,
        oauth: existing.as_ref().is_some_and(|c| c.oauth),
        imported_from: existing.and_then(|c| c.imported_from),
    };
    configs.retain(|c| c.id != id);
    configs.push(config.clone());
    save_configs(store, &configs)?;
    Ok(config)
}

pub fn set_imported(store: &Store, id: &str, source: &str) -> Result<(), String> {
    let mut configs = configs(store);
    if let Some(config) = configs.iter_mut().find(|c| c.id == id) {
        config.imported_from = Some(source.to_string());
    }
    save_configs(store, &configs)
}

pub fn delete(store: &Store, secrets: &Secrets, id: &str) -> Result<(), String> {
    let mut configs = configs(store);
    let config = configs
        .iter()
        .find(|c| c.id == id)
        .cloned()
        .ok_or("This MCP server does not exist.")?;
    for name in &config.secret_names {
        secrets.set(&secret_key(id, name), None)?;
    }
    secrets.set(&token_key(id), None)?;
    configs.retain(|c| c.id != id);
    save_configs(store, &configs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource_mcp_config(dir: &std::path::Path) -> McpConfig {
        McpConfig {
            id: "resource-mcp".into(),
            name: "resource-mcp".into(),
            enabled: true,
            transport: McpTransport::Stdio {
                command: dir.join("missing-server.exe").display().to_string(),
                args: vec![],
                cwd: Some(dir.display().to_string()),
            },
            secret_names: vec![],
            oauth: false,
            imported_from: None,
        }
    }

    #[tokio::test]
    async fn resource_mcp_disconnect_cancels_waiting_admission_without_late_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let data = crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        };
        let secrets = Arc::new(Secrets::new(&data));
        let store = Arc::new(Store::open(&dir.path().join("mcp.db")).unwrap());
        let config = resource_mcp_config(dir.path());
        let mcp = Arc::new(Mcp::default());
        let pool = Arc::new(crate::pool::Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 95.0, 4));
        let pending = tokio::spawn({
            let mcp = mcp.clone();
            let pool = pool.clone();
            let store = store.clone();
            let secrets = secrets.clone();
            let config = config.clone();
            async move {
                mcp.connect(&config, &store, &secrets, &pool).await;
            }
        });
        tokio::time::timeout(Duration::from_secs(2), async {
            while pool.lanes().iter().all(|l| l.waiting.is_empty()) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
        mcp.disconnect(&config.id).await;
        tokio::time::timeout(Duration::from_secs(2), pending)
            .await
            .unwrap()
            .unwrap();
        assert!(!lock(&mcp.states).contains_key(&config.id));
        assert!(pool.lanes().iter().all(|l| l.waiting.is_empty()));
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
    }

    #[tokio::test]
    async fn resource_mcp_spawn_error_and_closed_pool_release_or_refuse_the_lease() {
        let dir = tempfile::tempdir().unwrap();
        let config = resource_mcp_config(dir.path());
        let pool = Arc::new(crate::pool::Pool::default());
        pool.simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
        let cancel = CancellationToken::new();
        assert!(Client::connect(&config, &[], None, &pool, &cancel)
            .await
            .is_err());
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
        pool.stop();
        assert!(Client::connect(&config, &[], None, &pool, &cancel)
            .await
            .is_err());
        assert_eq!(pool.snapshot().reserved_memory_bytes, 0);
    }

    #[test]
    fn a_character_cut_by_a_chunk_boundary_stays_whole() {
        let sent = "{\"text\":\"Привет, 世界 \u{1F600}\"}";
        let text = format!("data: {sent}\n\n");
        // Every split point, also inside a character.
        for cut in 1..text.len() {
            let mut reader = SseReader::default();
            let mut events = reader.feed(&text.as_bytes()[..cut]);
            events.extend(reader.feed(&text.as_bytes()[cut..]));
            assert_eq!(
                events,
                [("message".to_string(), sent.to_string())],
                "cut at {cut}"
            );
        }
    }

    #[test]
    fn event_stream_is_split_into_events() {
        let mut reader = SseReader::default();
        assert!(reader
            .feed(b"event: endpoint\ndata: /messages?s")
            .is_empty());
        let events = reader.feed(b"=1\n\ndata: {\"id\":1}\r\n\r\n: ping\n\n");
        assert_eq!(
            events,
            [
                ("endpoint".into(), "/messages?s=1".into()),
                ("message".into(), "{\"id\":1}".into())
            ]
        );
    }

    #[test]
    fn tool_names_are_prefixed_short_and_unique() {
        assert_eq!(full_name("My Files!", "read"), "mcp__my_files__read");
        assert_eq!(full_name("x", &"t".repeat(100)).len(), 64);
        let taken = vec!["mcp__files__read".to_string()];
        let other = unique_name("id-2", "Files", "read", &taken);
        assert_ne!(other, "mcp__files__read");
        assert!(other.starts_with("mcp__files__read_") && other.len() <= 64);
        let long_a = unique_name("a", "x", &"t".repeat(100), &[]);
        let long_b = unique_name("b", "x", &"t".repeat(100), &[]);
        assert_ne!(long_a, long_b, "names cut short stay apart");
        assert_eq!(rule_name("id-1", "read"), "mcp:id-1:read");
    }

    #[test]
    fn content_is_made_readable() {
        let content = json!([
            { "type": "text", "text": "hello" },
            { "type": "image", "mimeType": "image/png", "data": "AAAA" },
            { "type": "resource", "resource": { "uri": "file:///a", "text": "inside" } }
        ]);
        assert_eq!(content_text(&content), "hello\n[image image/png]\ninside");
    }
}
