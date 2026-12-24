//! A scripted OpenAI-compatible server for tests: every chat request takes the next reply.

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{stream, StreamExt};
use serde_json::{json, Value};

use crate::Protocol;

pub const DONE: &str = "data: [DONE]";

pub enum Reply {
    Sse {
        lines: Vec<String>,
        /// Pause before every line.
        delay: Duration,
        /// Drop the connection after the last line.
        cut: bool,
    },
    Status(u16, String),
    /// An error status with response headers, such as a rate limit with its reset time.
    StatusWithHeaders(u16, String, Vec<(String, String)>),
}

impl Reply {
    pub fn sse(lines: Vec<String>) -> Self {
        Self::Sse {
            lines,
            delay: Duration::ZERO,
            cut: false,
        }
    }

    /// A plain answer streamed word by word.
    pub fn text(text: &str) -> Self {
        let mut lines: Vec<String> = text
            .split_inclusive(' ')
            .map(|part| data(json!({ "content": part })))
            .collect();
        lines.extend([finish("stop"), usage(100, 10), DONE.to_string()]);
        Self::sse(lines)
    }

    /// Tool calls as `(id, name, arguments)`, each sent whole in its own chunk.
    pub fn tool_calls(calls: &[(&str, &str, &str)]) -> Self {
        let mut lines: Vec<String> = calls
            .iter()
            .enumerate()
            .map(|(index, (id, name, arguments))| {
                data(json!({ "tool_calls": [{
                    "index": index, "id": id, "type": "function",
                    "function": { "name": name, "arguments": arguments }
                }] }))
            })
            .collect();
        lines.extend([finish("tool_calls"), usage(100, 10), DONE.to_string()]);
        Self::sse(lines)
    }
}

/// A chunk carrying `delta`.
pub fn data(delta: Value) -> String {
    format!(
        "data: {}",
        json!({ "choices": [{ "index": 0, "delta": delta }] })
    )
}

pub fn finish(reason: &str) -> String {
    format!(
        "data: {}",
        json!({ "choices": [{ "index": 0, "delta": {}, "finish_reason": reason }] })
    )
}

pub fn usage(prompt_tokens: u32, completion_tokens: u32) -> String {
    format!(
        "data: {}",
        json!({ "choices": [], "usage": {
            "prompt_tokens": prompt_tokens,
            "completion_tokens": completion_tokens,
            "total_tokens": prompt_tokens + completion_tokens,
        } })
    )
}

#[derive(Debug, Clone)]
pub struct Recorded {
    pub authorization: Option<String>,
    /// The path of the API, and Anthropic's key and version headers.
    pub path: String,
    pub api_key: Option<String>,
    pub api_version: Option<String>,
    pub body: Value,
}

struct Shared {
    replies: Mutex<VecDeque<Reply>>,
    /// Replies kept for requests that name a given model.
    by_model: Mutex<std::collections::HashMap<String, VecDeque<Reply>>>,
    requests: Mutex<Vec<Recorded>>,
    models: Mutex<Value>,
    headers: Mutex<Vec<(String, String)>>,
    image_requests: Mutex<Vec<Value>>,
    search_requests: Mutex<Vec<Value>>,
}

/// Addresses that answer like a provider's own host.
static NATIVE: Mutex<Vec<(String, Protocol)>> = Mutex::new(Vec::new());

pub(crate) fn native_protocol(base_url: &str) -> Option<Protocol> {
    let list = NATIVE.lock().unwrap();
    let found = list.iter().find(|(url, _)| url == base_url);
    found.map(|(_, protocol)| *protocol)
}

/// One event of a native API.
pub fn event(event: Value) -> String {
    format!(
        "event: {}\ndata: {event}",
        event["type"].as_str().unwrap_or_default()
    )
}

pub struct MockServer {
    /// Base URL to give to the provider.
    pub url: String,
    shared: Arc<Shared>,
}

impl MockServer {
    pub async fn start(replies: Vec<Reply>) -> Self {
        let shared = Arc::new(Shared {
            replies: Mutex::new(replies.into()),
            by_model: Mutex::default(),
            requests: Mutex::new(Vec::new()),
            models: Mutex::new(
                json!({ "data": [{ "id": "mock-model", "context_length": 100000 }] }),
            ),
            headers: Mutex::new(Vec::new()),
            image_requests: Mutex::new(Vec::new()),
            search_requests: Mutex::new(Vec::new()),
        });
        let app = Router::new()
            .route("/chat/completions", post(chat))
            .route("/responses", post(chat))
            .route("/messages", post(chat))
            .route("/models", get(models))
            .route("/image/generate", post(image))
            .route("/augment/search", post(search))
            .with_state(shared.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let url = format!("http://{}", listener.local_addr().expect("mock address"));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { url, shared }
    }

    /// Like `start`, but Henia takes the address for the host of the native API.
    pub async fn start_native(protocol: Protocol, replies: Vec<Reply>) -> Self {
        let server = Self::start(replies).await;
        NATIVE.lock().unwrap().push((server.url.clone(), protocol));
        server
    }

    pub fn push(&self, reply: Reply) {
        self.shared.replies.lock().unwrap().push_back(reply);
    }

    /// Replaces the body returned by `GET /models`.
    pub fn set_models(&self, models: Value) {
        *self.shared.models.lock().unwrap() = models;
    }

    /// A reply for the next request that asks for `model`. These go before the shared queue.
    pub fn push_for(&self, model: &str, reply: Reply) {
        self.shared
            .by_model
            .lock()
            .unwrap()
            .entry(model.to_string())
            .or_default()
            .push_back(reply);
    }

    /// Headers added to every chat response.
    pub fn set_headers(&self, headers: &[(&str, &str)]) {
        *self.shared.headers.lock().unwrap() = headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
    }

    /// Image generation requests received so far.
    pub fn image_requests(&self) -> Vec<Value> {
        self.shared.image_requests.lock().unwrap().clone()
    }

    /// Web search requests received so far.
    pub fn search_requests(&self) -> Vec<Value> {
        self.shared.search_requests.lock().unwrap().clone()
    }

    /// Chat requests received so far.
    pub fn requests(&self) -> Vec<Recorded> {
        self.shared.requests.lock().unwrap().clone()
    }
}

/// A 1x1 PNG.
pub const TINY_PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

/// As many images as `variants` asks for.
/// As many images as `variants` asks for, said to be blurred when `safe_mode` is on, like
/// Venice does for some images.
async fn image(State(shared): State<Arc<Shared>>, Json(body): Json<Value>) -> Response {
    let count = body["variants"].as_u64().unwrap_or(1);
    let blurred = body["safe_mode"] == true;
    shared.image_requests.lock().unwrap().push(body);
    let images: Vec<&str> = (0..count).map(|_| TINY_PNG).collect();
    let mut response =
        Json(json!({ "id": "generate-mock", "images": images, "timing": { "total": 5 } }))
            .into_response();
    if blurred {
        response.headers_mut().insert(
            "x-venice-is-blurred",
            axum::http::HeaderValue::from_static("true"),
        );
    }
    response
}

/// Two results for any query, like Venice's `/augment/search`.
async fn search(State(shared): State<Arc<Shared>>, Json(body): Json<Value>) -> Json<Value> {
    let query = body["query"].as_str().unwrap_or_default().to_string();
    shared.search_requests.lock().unwrap().push(body);
    Json(json!({ "query": query, "results": [
        { "title": format!("About {query}"), "url": "https://example.com/a", "content": "First result.", "date": "2026-01-01" },
        { "title": "Second", "url": "https://example.com/b", "content": "Second result.", "date": "" }
    ] }))
}

async fn models(State(shared): State<Arc<Shared>>) -> Json<Value> {
    Json(shared.models.lock().unwrap().clone())
}

async fn chat(
    State(shared): State<Arc<Shared>>,
    uri: Uri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let header = |name: &str| {
        let value = headers.get(name).and_then(|v| v.to_str().ok());
        value.map(str::to_string)
    };
    let model = body["model"].as_str().unwrap_or_default().to_string();
    shared.requests.lock().unwrap().push(Recorded {
        authorization: header("authorization"),
        path: uri.path().to_string(),
        api_key: header("x-api-key"),
        api_version: header("anthropic-version"),
        body,
    });
    let for_model = shared
        .by_model
        .lock()
        .unwrap()
        .get_mut(&model)
        .and_then(VecDeque::pop_front);
    let reply = for_model.or_else(|| shared.replies.lock().unwrap().pop_front());
    let (lines, delay, cut) = match reply {
        Some(Reply::Sse { lines, delay, cut }) => (lines, delay, cut),
        Some(Reply::Status(code, body)) => return status(code, body),
        Some(Reply::StatusWithHeaders(code, body, headers)) => {
            let mut response = status(code, body);
            for (name, value) in headers {
                if let (Ok(name), Ok(value)) = (
                    axum::http::HeaderName::from_bytes(name.as_bytes()),
                    axum::http::HeaderValue::from_str(&value),
                ) {
                    response.headers_mut().insert(name, value);
                }
            }
            return response;
        }
        None => {
            return status(
                500,
                r#"{"error":"mock: no scripted reply left"}"#.to_string(),
            )
        }
    };
    let mut items: Vec<io::Result<String>> =
        lines.into_iter().map(|l| Ok(format!("{l}\n\n"))).collect();
    if cut {
        items.push(Err(io::Error::other("mock: connection cut")));
    }
    let body = stream::iter(items).then(move |item| async move {
        tokio::time::sleep(delay).await;
        item
    });
    let mut response = Response::builder().header("content-type", "text/event-stream");
    for (name, value) in shared.headers.lock().unwrap().iter() {
        response = response.header(name.as_str(), value.as_str());
    }
    response
        .body(Body::from_stream(body))
        .expect("mock response")
}

fn status(code: u16, body: String) -> Response {
    Response::builder()
        .status(StatusCode::from_u16(code).expect("status code"))
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("mock response")
}
