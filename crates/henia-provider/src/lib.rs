//! Client for OpenAI-compatible chat completion APIs, and for the native APIs of OpenAI
//! (Responses) and Anthropic (Messages) at their own addresses.
//!
//! The request body is built by [`Provider::chat_body`] and sent unchanged by
//! [`Provider::stream_chat`], so what the caller shows to the user is what goes out.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use henia_protocol::{ModelInfo, ProviderKind, ProviderLimits, ToolCall, Usage};
use serde_json::{json, Value};

mod anthropic;
#[cfg(feature = "mock")]
pub mod mock;
mod native;
mod responses;

pub use native::{rejects_native_turns, NativeTurn, Protocol};

pub const VENICE_BASE_URL: &str = "https://api.venice.ai/api/v1";

/// A message in the OpenAI wire shape.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatMessage {
    System(String),
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<ToolCall>,
        /// The answer as a native API sent it, used where it still fits the request.
        native: Option<NativeTurn>,
    },
    Tool {
        call_id: String,
        text: String,
    },
    /// A status note at the end of the request (the budget line), sent as a user message.
    /// It changes from one request to the next, so it is never marked for the cache.
    Note(String),
    /// Pictures a tool brought back (camera shots), as a user message after the tool
    /// results, for models that see images. Each image is a `data:` URL.
    UserImages {
        text: String,
        images: Vec<String>,
    },
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    /// JSON schema of the arguments.
    pub parameters: Value,
}

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDef>,
    /// What the model list said about the model.
    pub info: Option<ModelInfo>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delta<'a> {
    Text(&'a str),
    Reasoning(&'a str),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Completion {
    pub text: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Option<Usage>,
    /// Prompt tokens served from the provider's cache, when it says.
    pub cached_tokens: u32,
    /// Prompt tokens written to the cache: OpenRouter's `cache_write_tokens`, Venice's
    /// `cache_creation_input_tokens`.
    pub cache_write_tokens: u32,
    /// What the provider says the request cost, in USD.
    pub cost_usd: Option<f64>,
    /// Balance and rate limits from the response headers. `provider_id` and `updated_at`
    /// are left for the caller.
    pub limits: Option<ProviderLimits>,
    /// Native APIs: the answer to send back with the next requests.
    pub native: Option<NativeTurn>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProviderError {
    /// 401
    Auth,
    /// 402
    NoBalance,
    /// 400
    BadRequest(String),
    /// 429 after all retries
    /// The limit is still hit after the quick retries, or it resets later than they would
    /// wait. `reset_at` is when it resets, Unix time in milliseconds, if the provider said.
    RateLimited {
        message: String,
        reset_at: Option<u64>,
    },
    Http {
        status: u16,
        message: String,
    },
    /// An error object arrived inside the stream.
    Api(String),
    Network(String),
    /// No connection could be made: nothing reached the provider, so the request can be
    /// sent again safely once it is reachable.
    Unreachable(String),
    /// The stream ended without a finish marker.
    StreamInterrupted,
}

impl fmt::Display for ProviderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth => write!(
                f,
                "The provider rejected the API key (401). Check the key in provider settings."
            ),
            Self::NoBalance => write!(
                f,
                "The provider account has no balance left (402). Top up the account and try again."
            ),
            Self::BadRequest(m) => write!(f, "The provider rejected the request (400): {m}"),
            Self::RateLimited { message: m, .. } => {
                write!(f, "Rate limit reached (429), retries did not help: {m}")
            }
            Self::Http { status, message } => {
                write!(f, "The provider returned HTTP {status}: {message}")
            }
            Self::Api(m) => write!(f, "The provider reported an error: {m}"),
            Self::Network(m) => write!(f, "Could not reach the provider: {m}"),
            Self::Unreachable(m) => write!(f, "No connection to the provider: {m}"),
            Self::StreamInterrupted => write!(
                f,
                "The response stream was cut off before the model finished."
            ),
        }
    }
}

impl std::error::Error for ProviderError {}

pub struct Provider {
    kind: ProviderKind,
    base_url: String,
    api_key: Option<String>,
    http: reqwest::Client,
    /// Retries after the first attempt for 429, 500, 503 and 529 (Anthropic is overloaded).
    pub max_retries: u32,
    /// Delay before the first retry, doubled each time.
    pub retry_base: Duration,
}

impl Provider {
    pub fn new(kind: ProviderKind, base_url: &str, api_key: Option<String>) -> Self {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(180))
            .build()
            .unwrap_or_default();
        Self {
            kind,
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.filter(|k| !k.is_empty()),
            http,
            max_retries: 3,
            retry_base: Duration::from_millis(500),
        }
    }

    /// The API that serves the model here.
    pub fn protocol(&self, model: &str) -> Protocol {
        match native::protocol_of(&self.base_url) {
            Protocol::Responses if responses::chat_only(model) => Protocol::ChatCompletions,
            protocol => protocol,
        }
    }

    pub fn chat_url(&self, model: &str) -> String {
        let path = match self.protocol(model) {
            Protocol::ChatCompletions => "chat/completions",
            Protocol::Responses => "responses",
            Protocol::Messages => "messages",
        };
        format!("{}/{path}", self.base_url)
    }

    /// The headers that carry the key, for showing a request without it: the name and what
    /// stands before the key.
    pub fn key_header(&self) -> (&'static str, &'static str) {
        match native::protocol_of(&self.base_url) {
            Protocol::Messages => ("x-api-key", ""),
            _ => ("Authorization", "Bearer "),
        }
    }

    /// Whether the model sees pictures, where the model list does not say.
    pub fn sees_images(&self, model: &str) -> Option<bool> {
        match self.protocol(model) {
            Protocol::Messages => model.starts_with("claude-").then_some(true),
            Protocol::Responses => responses::sees_images(model),
            Protocol::ChatCompletions => None,
        }
    }

    fn sign(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let native = native::protocol_of(&self.base_url) == Protocol::Messages;
        let request = if native {
            request.header("anthropic-version", anthropic::VERSION)
        } else {
            request
        };
        match &self.api_key {
            Some(key) if native => request.header("x-api-key", key),
            Some(key) => request.bearer_auth(key),
            None => request,
        }
    }

    /// Fields Henia adds to every chat request for this kind of provider.
    pub fn extra_body(kind: ProviderKind) -> Option<Value> {
        match kind {
            // Venice appends its own system prompt unless told not to.
            ProviderKind::Venice => {
                Some(json!({ "venice_parameters": { "include_venice_system_prompt": false } }))
            }
            ProviderKind::Openrouter
            | ProviderKind::Openai
            | ProviderKind::Anthropic
            | ProviderKind::OpenaiCompatible => None,
        }
    }

    pub fn chat_body(&self, request: &ChatRequest) -> Value {
        let reasoning = !native::reasoning_refused(&self.base_url, &request.model);
        match self.protocol(&request.model) {
            Protocol::Messages => return anthropic::body(request, reasoning),
            Protocol::Responses => return responses::body(request, reasoning),
            Protocol::ChatCompletions => {}
        }
        let messages: Vec<Value> = request.messages.iter().map(message_json).collect();
        let mut body = json!({
            "model": request.model,
            "messages": messages,
            "stream": true,
            "stream_options": { "include_usage": true },
        });
        if !request.tools.is_empty() {
            let tools: Vec<Value> = request
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = Value::Array(tools);
        }
        if let Some(Value::Object(extra)) = Self::extra_body(self.kind) {
            for (key, value) in extra {
                body[key] = value;
            }
        }
        if needs_cache_markers(self.kind, &request.model) {
            let notes = request
                .messages
                .iter()
                .rev()
                .take_while(|m| matches!(m, ChatMessage::Note(_)))
                .count();
            mark_cache(&mut body["messages"], notes);
        }
        body
    }

    /// Sends `body` and reads the stream to the end, reporting text and reasoning as they arrive.
    /// Dropping the returned future aborts the request.
    pub async fn stream_chat(
        &self,
        body: &Value,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<Completion, ProviderError> {
        let mut attempt = 0;
        loop {
            let mut silent = true;
            let result = self
                .stream_once(body, &mut |delta| {
                    silent = false;
                    on_delta(delta);
                })
                .await;
            // The native APIs report an overload inside a stream they have accepted. Before
            // the first words it is as good as an error status.
            let failed = matches!(
                result,
                Err(ProviderError::Http {
                    status: 500 | 529,
                    ..
                })
            );
            let native = self.protocol(body["model"].as_str().unwrap_or_default())
                != Protocol::ChatCompletions;
            if !(failed && native && silent) || attempt >= self.max_retries {
                return result;
            }
            tokio::time::sleep(self.retry_base * 2u32.pow(attempt)).await;
            attempt += 1;
        }
    }

    async fn stream_once(
        &self,
        body: &Value,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<Completion, ProviderError> {
        let model = body["model"].as_str().unwrap_or_default();
        let protocol = self.protocol(model);
        let response = match self.send_to(&self.chat_url(model), body).await {
            // Not every model and account may show its reasoning: go on without it.
            Err(error) if protocol != Protocol::ChatCompletions => {
                let field = match protocol {
                    Protocol::Messages => "thinking",
                    _ => "reasoning",
                };
                if body.get(field).is_none() || !native::rejects_reasoning(&error) {
                    return Err(error);
                }
                native::refuse_reasoning(&self.base_url, model);
                let mut plain = body.clone();
                if let Some(fields) = plain.as_object_mut() {
                    fields.remove(field);
                }
                self.send_to(&self.chat_url(model), &plain).await?
            }
            sent => sent?,
        };
        let limits = limits_from(response.headers());
        let mut stream = response.bytes_stream();
        let mut parser = match protocol {
            Protocol::Messages => Parser::Messages(anthropic::Parser::default()),
            Protocol::Responses => Parser::Responses(responses::Parser::default()),
            Protocol::ChatCompletions => Parser::Chat(StreamParser::default()),
        };
        let finish = |parser: Parser| {
            parser.finish(body).map(|completion| Completion {
                limits,
                ..completion
            })
        };
        let mut buffer: Vec<u8> = Vec::new();
        while let Some(chunk) = stream.next().await {
            // A transport error in the middle of the body is a cut stream.
            let Ok(chunk) = chunk else {
                return Err(ProviderError::StreamInterrupted);
            };
            buffer.extend_from_slice(&chunk);
            while let Some(end) = buffer.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buffer.drain(..=end).collect();
                parser.feed_line(&String::from_utf8_lossy(&line), on_delta)?;
                if parser.done() {
                    return finish(parser);
                }
            }
        }
        parser.feed_line(&String::from_utf8_lossy(&buffer), on_delta)?;
        finish(parser)
    }

    pub fn image_url(&self) -> String {
        format!("{}/image/generate", self.base_url)
    }

    pub fn kind(&self) -> ProviderKind {
        self.kind
    }

    /// `POST /image/generate` (Venice): the answer carries the images in base64. The flag
    /// is Venice's `x-venice-is-blurred`: some images were blurred.
    pub async fn generate_image(&self, body: &Value) -> Result<(Value, bool), ProviderError> {
        let response = self.send_to(&self.image_url(), body).await?;
        let blurred = response
            .headers()
            .get("x-venice-is-blurred")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("true"));
        let body = response
            .json()
            .await
            .map_err(|e| ProviderError::Network(e.without_url().to_string()))?;
        Ok((body, blurred))
    }

    pub fn search_url(&self) -> String {
        format!("{}/augment/search", self.base_url)
    }

    /// `POST /augment/search` (Venice): web results as `{query, results: [{title, url,
    /// content, date}]}`.
    pub async fn web_search(&self, query: &str, limit: u32) -> Result<Value, ProviderError> {
        let body = json!({ "query": query, "limit": limit.clamp(1, 20) });
        let response = self.send_to(&self.search_url(), &body).await?;
        response
            .json()
            .await
            .map_err(|e| ProviderError::Network(e.without_url().to_string()))
    }

    async fn send_to(&self, url: &str, body: &Value) -> Result<reqwest::Response, ProviderError> {
        let mut attempt = 0;
        loop {
            let request = self.sign(self.http.post(url).json(body));
            let response = request.send().await.map_err(|e| {
                let connect = e.is_connect();
                let text = e.without_url().to_string();
                if connect {
                    ProviderError::Unreachable(text)
                } else {
                    ProviderError::Network(text)
                }
            })?;
            let status = response.status().as_u16();
            if response.status().is_success() {
                return Ok(response);
            }
            let now = now_ms();
            let reset = reset_at(response.headers(), now);
            let text = response.text().await.unwrap_or_default();
            // No money left looks like a rate limit at OpenAI and like a bad request at
            // Anthropic. Waiting would not help.
            if native::protocol_of(&self.base_url) != Protocol::ChatCompletions
                && (text.contains("insufficient_quota")
                    || text.contains("credit balance is too low"))
            {
                return Err(ProviderError::NoBalance);
            }
            let message = error_message(&text);
            // A limit that resets later than a minute away is not retried here: the caller
            // waits for it.
            let long = status == 429 && reset.is_some_and(|at| at > now + 60_000);
            let retryable = matches!(status, 429 | 500 | 503 | 529) && !long;
            if retryable && attempt < self.max_retries {
                let mut delay = self.retry_base * 2u32.pow(attempt);
                if let (429, Some(at)) = (status, reset) {
                    delay = delay.max(Duration::from_millis(at.saturating_sub(now)));
                }
                tokio::time::sleep(delay).await;
                attempt += 1;
                continue;
            }
            return Err(match status {
                400 => ProviderError::BadRequest(message),
                401 => ProviderError::Auth,
                402 => ProviderError::NoBalance,
                429 => ProviderError::RateLimited {
                    message,
                    reset_at: reset,
                },
                _ => ProviderError::Http { status, message },
            });
        }
    }

    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        let mut url = format!("{}/models", self.base_url);
        match self.kind {
            ProviderKind::Venice => url.push_str("?type=text"),
            // The list is paged, 20 by default and 1000 at most.
            _ if self.kind == ProviderKind::Anthropic
                || native::protocol_of(&self.base_url) == Protocol::Messages =>
            {
                url.push_str("?limit=1000")
            }
            _ => {}
        }
        let mut request = self.http.get(url).timeout(Duration::from_secs(30));
        let native = native::protocol_of(&self.base_url) == Protocol::Messages;
        request = match (&self.api_key, self.kind) {
            // A proxy: the chat goes with a bearer key, the list wants Anthropic's headers.
            (Some(key), ProviderKind::Anthropic) if !native => request
                .header("x-api-key", key)
                .header("anthropic-version", anthropic::VERSION),
            _ => self.sign(request),
        };
        let response = request
            .send()
            .await
            .map_err(|e| ProviderError::Network(e.without_url().to_string()))?;
        let status = response.status().as_u16();
        let text = response
            .text()
            .await
            .map_err(|e| ProviderError::Network(e.without_url().to_string()))?;
        match status {
            200..=299 => {}
            401 => return Err(ProviderError::Auth),
            402 => return Err(ProviderError::NoBalance),
            _ => {
                return Err(ProviderError::Http {
                    status,
                    message: error_message(&text),
                })
            }
        }
        let body: Value = serde_json::from_str(&text).map_err(|e| ProviderError::Http {
            status,
            message: format!("the model list is not valid JSON: {e}"),
        })?;
        let models = body["data"].as_array().cloned().unwrap_or_default();
        Ok(models.iter().filter_map(model_info).collect())
    }
}

/// Claude models cache a prompt only up to a `cache_control` marker. OpenRouter needs
/// them in the request. Venice places its own for Claude (on the system message and the
/// user message before the last), and its documentation does not say whether markers
/// of ours replace them, so none are added there: more than four would be refused.
/// Anthropic itself is served over its Messages API, which places its own. OpenAI, DeepSeek, Grok and
/// Gemini models cache by themselves.
pub fn needs_cache_markers(kind: ProviderKind, model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    let claude = model.starts_with("anthropic/") || model.contains("claude");
    kind == ProviderKind::Openrouter && claude
}

/// Markers on the system message, the last user message and the last answer after it:
/// the stable prefix, then as much of the conversation as the next turn will repeat. The
/// last `notes` messages are status notes that the next request does not repeat.
fn mark_cache(messages: &mut Value, notes: usize) {
    let Some(all) = messages.as_array_mut() else {
        return;
    };
    let kept = all.len().saturating_sub(notes);
    let list = &mut all[..kept];
    let text_of = |m: &Value| m["content"].as_str().filter(|t| !t.is_empty()).is_some();
    let mut marks: Vec<usize> = Vec::new();
    if list
        .first()
        .is_some_and(|m| m["role"] == "system" && text_of(m))
    {
        marks.push(0);
    }
    let last_user = list.iter().rposition(|m| m["role"] == "user" && text_of(m));
    if let Some(user) = last_user {
        marks.push(user);
        if let Some(answer) = list[user..]
            .iter()
            .rposition(|m| m["role"] == "assistant" && text_of(m))
        {
            marks.push(user + answer);
        }
    }
    marks.dedup();
    for index in marks {
        let message = &mut list[index];
        let text = message["content"].take();
        message["content"] = json!([{
            "type": "text",
            "text": text,
            "cache_control": { "type": "ephemeral" }
        }]);
    }
}

fn message_json(message: &ChatMessage) -> Value {
    match message {
        ChatMessage::System(text) => json!({ "role": "system", "content": text }),
        // Not a system message: the OpenAI compatible endpoint of Anthropic moves every
        // system message to the front, where a changing note would undo the cache.
        ChatMessage::User(text) | ChatMessage::Note(text) => {
            json!({ "role": "user", "content": text })
        }
        ChatMessage::Assistant {
            text, tool_calls, ..
        } => {
            let mut value = json!({ "role": "assistant", "content": text });
            if !tool_calls.is_empty() {
                let calls: Vec<Value> = tool_calls
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "type": "function",
                            "function": { "name": c.name, "arguments": c.arguments },
                        })
                    })
                    .collect();
                value["tool_calls"] = Value::Array(calls);
            }
            value
        }
        ChatMessage::Tool { call_id, text } => {
            json!({ "role": "tool", "tool_call_id": call_id, "content": text })
        }
        ChatMessage::UserImages { text, images } => {
            let mut parts = vec![json!({ "type": "text", "text": text })];
            parts.extend(
                images
                    .iter()
                    .map(|url| json!({ "type": "image_url", "image_url": { "url": url } })),
            );
            json!({ "role": "user", "content": parts })
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// When a rate limit resets, from `Retry-After` (seconds) or `x-ratelimit-reset-*`, which
/// providers send as a Unix time in milliseconds or seconds, as seconds to wait, or as a
/// duration like `6m0s`. The latest of the times given wins.
fn reset_at(headers: &reqwest::header::HeaderMap, now: u64) -> Option<u64> {
    let parse = |text: &str| -> Option<u64> {
        let text = text.trim();
        if let Ok(number) = text.parse::<f64>() {
            return Some(match number {
                n if n > 1e12 => n as u64,
                n if n > 1e9 => (n * 1000.0) as u64,
                n => now + (n * 1000.0) as u64,
            });
        }
        // `1h2m3.5s`, `6m0s`, `500ms`.
        let mut total = 0.0;
        let mut digits = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c.is_ascii_digit() || c == '.' {
                digits.push(c);
                continue;
            }
            let value: f64 = digits.parse().ok()?;
            digits.clear();
            total += match c {
                'h' => value * 3_600_000.0,
                'm' if chars.peek() == Some(&'s') => {
                    chars.next();
                    value
                }
                'm' => value * 60_000.0,
                's' => value * 1000.0,
                _ => return None,
            };
        }
        digits.is_empty().then_some(now + total as u64)
    };
    [
        "retry-after",
        "x-ratelimit-reset-requests",
        "x-ratelimit-reset-tokens",
    ]
    .iter()
    .filter_map(|name| headers.get(*name)?.to_str().ok().and_then(parse))
    .max()
}

/// Balance and rate limit headers, `None` when the provider sends none of them.
fn limits_from(headers: &reqwest::header::HeaderMap) -> Option<ProviderLimits> {
    let text = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim().to_string())
    };
    let float = |name: &str| text(name).and_then(|v| v.parse::<f64>().ok());
    // Anthropic: `anthropic-ratelimit-requests-limit` for `x-ratelimit-limit-requests`.
    let limit = |field: &str, what: &str| {
        text(&format!("x-ratelimit-{field}-{what}"))
            .or_else(|| text(&format!("anthropic-ratelimit-{what}-{field}")))
    };
    let int = |field: &str, what: &str| limit(field, what).and_then(|v| v.parse::<u64>().ok());
    let limits = ProviderLimits {
        balance_usd: float("x-venice-balance-usd"),
        balance_diem: float("x-venice-balance-diem"),
        requests_limit: int("limit", "requests"),
        requests_remaining: int("remaining", "requests"),
        tokens_limit: int("limit", "tokens"),
        tokens_remaining: int("remaining", "tokens"),
        requests_reset: limit("reset", "requests"),
        tokens_reset: limit("reset", "tokens"),
        ..Default::default()
    };
    let any = limits.balance_usd.is_some()
        || limits.balance_diem.is_some()
        || limits.requests_limit.is_some()
        || limits.requests_remaining.is_some()
        || limits.tokens_limit.is_some()
        || limits.tokens_remaining.is_some();
    any.then_some(limits)
}

/// Pulls a readable message out of an error body: `{"error": "text"}`, `{"error": {"message": ..}}`
/// or plain text.
fn error_message(body: &str) -> String {
    let mut message = match serde_json::from_str::<Value>(body) {
        Ok(value) => {
            let error = &value["error"];
            let text = error
                .as_str()
                .or_else(|| error["message"].as_str())
                .map(str::to_string)
                .unwrap_or_else(|| body.to_string());
            match value.get("details") {
                Some(details) if !details.is_null() => format!("{text} ({details})"),
                _ => text,
            }
        }
        Err(_) => body.trim().to_string(),
    };
    if message.is_empty() {
        message = "no details".to_string();
    }
    if message.chars().count() > 500 {
        message = message.chars().take(500).collect::<String>() + "...";
    }
    message
}

/// Reads one entry of a model list. Venice keeps the details in `model_spec`, OpenRouter
/// at the top level with prices per token as strings, Anthropic uses `display_name` and
/// `max_input_tokens`. Plain OpenAI-compatible servers send only `id`.
fn model_info(model: &Value) -> Option<ModelInfo> {
    let spec = &model["model_spec"];
    let caps = &spec["capabilities"];
    let number = |v: &Value| v.as_u64().and_then(|n| u32::try_from(n).ok());
    let parameters: Vec<&str> = model["supported_parameters"]
        .as_array()
        .map(|list| list.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let listed = |name: &str| (!parameters.is_empty()).then(|| parameters.contains(&name));
    let per_token = |v: &Value| {
        let price = v.as_str()?.parse::<f64>().ok()?;
        (price >= 0.0).then_some(price * 1_000_000.0)
    };
    let modalities = &model["architecture"]["input_modalities"];
    Some(ModelInfo {
        id: model["id"].as_str()?.to_string(),
        name: spec["name"]
            .as_str()
            .or_else(|| model["name"].as_str())
            .or_else(|| model["display_name"].as_str())
            .map(str::to_string),
        context_length: number(&spec["availableContextTokens"])
            .or_else(|| number(&model["context_length"]))
            .or_else(|| number(&model["max_input_tokens"])),
        max_completion_tokens: number(&spec["maxCompletionTokens"])
            .or_else(|| number(&model["top_provider"]["max_completion_tokens"]))
            .or_else(|| number(&model["max_tokens"])),
        supports_tools: caps["supportsFunctionCalling"]
            .as_bool()
            .or_else(|| listed("tools")),
        supports_vision: caps["supportsVision"]
            .as_bool()
            .or_else(|| {
                let list = modalities.as_array()?;
                Some(list.iter().any(|m| m == "image"))
            })
            .or_else(|| model["capabilities"]["image_input"]["supported"].as_bool()),
        // Anthropic: the way of thinking Henia asks for. Models before 4.6 have another one.
        supports_reasoning: caps["supportsReasoning"]
            .as_bool()
            .or_else(|| listed("reasoning"))
            .or_else(|| {
                model["capabilities"]["thinking"]["types"]["adaptive"]["supported"].as_bool()
            }),
        input_usd: spec["pricing"]["input"]["usd"]
            .as_f64()
            .or_else(|| per_token(&model["pricing"]["prompt"])),
        output_usd: spec["pricing"]["output"]["usd"]
            .as_f64()
            .or_else(|| per_token(&model["pricing"]["completion"])),
        uncensored: spec["uncensored"].as_bool(),
        // Venice: `cache_input` and `cache_write` beside `input`; OpenRouter: per token.
        cache_read_usd: spec["pricing"]["cache_input"]["usd"]
            .as_f64()
            .or_else(|| per_token(&model["pricing"]["input_cache_read"])),
        cache_write_usd: spec["pricing"]["cache_write"]["usd"]
            .as_f64()
            .or_else(|| per_token(&model["pricing"]["input_cache_write"])),
    })
}

/// The reader of a stream, by the API that sends it.
enum Parser {
    Chat(StreamParser),
    Responses(responses::Parser),
    Messages(anthropic::Parser),
}

impl Parser {
    fn feed_line(
        &mut self,
        line: &str,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<(), ProviderError> {
        if let Self::Chat(parser) = self {
            return parser.feed_line(line, on_delta);
        }
        // The name of an event is repeated as `type` in its data.
        let Some(event) = line
            .trim()
            .strip_prefix("data:")
            .and_then(|payload| serde_json::from_str::<Value>(payload.trim()).ok())
        else {
            return Ok(());
        };
        match self {
            Self::Chat(_) => Ok(()),
            Self::Responses(parser) => parser.event(&event, on_delta),
            Self::Messages(parser) => parser.event(&event, on_delta),
        }
    }

    fn done(&self) -> bool {
        match self {
            Self::Chat(parser) => parser.done,
            Self::Responses(parser) => parser.done(),
            Self::Messages(parser) => parser.done(),
        }
    }

    fn finish(self, body: &Value) -> Result<Completion, ProviderError> {
        match self {
            Self::Chat(parser) => parser.finish(),
            Self::Responses(parser) => parser.finish(body),
            Self::Messages(parser) => parser.finish(body),
        }
    }
}

/// Incremental reader of the SSE stream of chat completion chunks.
#[derive(Default)]
struct StreamParser {
    completion: Completion,
    /// Tool calls in order of appearance, with the `index` the server gave them.
    calls: Vec<(Option<u64>, ToolCall)>,
    /// `[DONE]` was seen.
    done: bool,
    /// A `finish_reason` was seen.
    finished: bool,
}

impl StreamParser {
    fn feed_line(
        &mut self,
        line: &str,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<(), ProviderError> {
        // Comments (keepalive), `event:` lines and blank separators carry nothing.
        let Some(payload) = line.trim().strip_prefix("data:") else {
            return Ok(());
        };
        let payload = payload.trim();
        if payload == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        // A chunk that is not JSON is skipped rather than failing the turn.
        let Ok(chunk) = serde_json::from_str::<Value>(payload) else {
            return Ok(());
        };
        if chunk.get("error").is_some_and(|e| !e.is_null()) {
            return Err(ProviderError::Api(error_message(payload)));
        }
        if let Some(usage) = chunk.get("usage").filter(|u| u.is_object()) {
            let count = |v: &Value| v.as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32;
            self.completion.usage = Some(Usage {
                prompt_tokens: count(&usage["prompt_tokens"]),
                completion_tokens: count(&usage["completion_tokens"]),
                reasoning_tokens: count(&usage["completion_tokens_details"]["reasoning_tokens"]),
            });
            let details = &usage["prompt_tokens_details"];
            self.completion.cached_tokens = count(&details["cached_tokens"]);
            self.completion.cache_write_tokens = count(&details["cache_write_tokens"])
                .max(count(&details["cache_creation_input_tokens"]));
        }
        // Venice: `cost.usd` next to the usage; OpenRouter: `usage.cost` in its credits (USD).
        let cost = chunk["cost"]["usd"]
            .as_f64()
            .or_else(|| chunk["usage"]["cost"]["usd"].as_f64())
            .or_else(|| chunk["usage"]["cost"].as_f64());
        if cost.is_some() {
            self.completion.cost_usd = cost;
        }
        let choice = &chunk["choices"][0];
        let delta = &choice["delta"];
        // OpenRouter names the field `reasoning`.
        if let Some(text) = delta["reasoning_content"]
            .as_str()
            .or_else(|| delta["reasoning"].as_str())
            .filter(|t| !t.is_empty())
        {
            self.completion.reasoning.push_str(text);
            on_delta(Delta::Reasoning(text));
        }
        if let Some(text) = delta["content"].as_str().filter(|t| !t.is_empty()) {
            self.completion.text.push_str(text);
            on_delta(Delta::Text(text));
        }
        for call in delta["tool_calls"].as_array().into_iter().flatten() {
            self.feed_tool_call(call);
        }
        if !choice["finish_reason"].is_null() {
            self.finished = true;
        }
        Ok(())
    }

    fn feed_tool_call(&mut self, call: &Value) {
        let index = call["index"].as_u64();
        let id = call["id"].as_str().filter(|s| !s.is_empty());
        let position = match index {
            Some(_) => self.calls.iter().position(|(i, _)| *i == index),
            // Without an index a new id starts a new call, anything else continues the last one.
            None => match (id, self.calls.last()) {
                (Some(id), Some((_, last))) if last.id != id => None,
                (_, Some(_)) => Some(self.calls.len() - 1),
                (_, None) => None,
            },
        };
        let position = position.unwrap_or_else(|| {
            let empty = ToolCall {
                id: String::new(),
                name: String::new(),
                arguments: String::new(),
            };
            self.calls.push((index, empty));
            self.calls.len() - 1
        });
        let slot = &mut self.calls[position].1;
        if let Some(id) = id {
            slot.id = id.to_string();
        }
        let function = &call["function"];
        if let Some(name) = function["name"].as_str().filter(|s| !s.is_empty()) {
            slot.name = name.to_string();
        }
        match &function["arguments"] {
            Value::String(part) => slot.arguments.push_str(part),
            Value::Null => {}
            // Some servers send the arguments as an object instead of a JSON string.
            other => slot.arguments.push_str(&other.to_string()),
        }
    }

    fn finish(mut self) -> Result<Completion, ProviderError> {
        if !self.done && !self.finished {
            return Err(ProviderError::StreamInterrupted);
        }
        for (n, (_, mut call)) in self.calls.into_iter().enumerate() {
            if call.name.is_empty() {
                continue;
            }
            if call.id.is_empty() {
                call.id = format!("call_{n}");
            }
            self.completion.tool_calls.push(call);
        }
        Ok(self.completion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(lines: &[&str]) -> Result<Completion, ProviderError> {
        let mut parser = StreamParser::default();
        for line in lines {
            parser.feed_line(line, &mut |_| {})?;
        }
        parser.finish()
    }

    #[test]
    fn calls_without_index_are_split_by_id() {
        let completion = parse(&[
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"a","function":{"name":"read_file","arguments":"{\"path\":"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"function":{"arguments":"\"x\"}"}}]}}]}"#,
            r#"data: {"choices":[{"delta":{"tool_calls":[{"id":"b","function":{"name":"list_dir","arguments":{"path":"."}}}]}}]}"#,
            r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        ])
        .unwrap();
        assert_eq!(completion.tool_calls.len(), 2);
        assert_eq!(completion.tool_calls[0].arguments, r#"{"path":"x"}"#);
        assert_eq!(completion.tool_calls[1].name, "list_dir");
        assert_eq!(completion.tool_calls[1].arguments, r#"{"path":"."}"#);
    }

    #[test]
    fn openrouter_and_anthropic_model_fields() {
        let openrouter = json!({
            "id": "a/b", "name": "A: B", "context_length": 1000,
            "architecture": { "input_modalities": ["text", "image"] },
            "pricing": { "prompt": "0.000002", "completion": "0.00001" },
            "top_provider": { "max_completion_tokens": 50 },
            "supported_parameters": ["max_tokens", "tools"]
        });
        let info = model_info(&openrouter).unwrap();
        assert_eq!(info.name.as_deref(), Some("A: B"));
        assert_eq!(
            (info.context_length, info.max_completion_tokens),
            (Some(1000), Some(50))
        );
        assert_eq!(
            (info.supports_tools, info.supports_reasoning),
            (Some(true), Some(false))
        );
        assert_eq!(info.supports_vision, Some(true));
        assert!((info.input_usd.unwrap() - 2.0).abs() < 1e-9);
        assert!((info.output_usd.unwrap() - 10.0).abs() < 1e-9);

        let anthropic = json!({
            "id": "claude-x", "display_name": "Claude X",
            "max_input_tokens": 200000, "max_tokens": 64000
        });
        let info = model_info(&anthropic).unwrap();
        assert_eq!(info.name.as_deref(), Some("Claude X"));
        assert_eq!(
            (info.context_length, info.max_completion_tokens),
            (Some(200000), Some(64000))
        );
        assert_eq!(info.supports_tools, None, "unknown, not false");
    }

    #[test]
    fn openrouter_reasoning_field() {
        let completion = parse(&[
            r#"data: {"choices":[{"delta":{"reasoning":"hm"}}]}"#,
            r#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
        ])
        .unwrap();
        assert_eq!(
            (completion.reasoning.as_str(), completion.text.as_str()),
            ("hm", "ok")
        );
    }

    #[test]
    fn junk_lines_are_ignored() {
        let completion = parse(&[
            ": keepalive",
            "",
            "event: message",
            "data: not json",
            r#"data: {"choices":[]}"#,
            r#"data:{"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
        ])
        .unwrap();
        assert_eq!(completion.text, "ok");
    }

    #[test]
    fn error_bodies() {
        assert_eq!(error_message(r#"{"error":"bad model"}"#), "bad model");
        assert_eq!(error_message(r#"{"error":{"message":"nope"}}"#), "nope");
        assert_eq!(
            error_message(r#"{"error":"bad","details":{"field":"x"}}"#),
            r#"bad ({"field":"x"})"#
        );
        assert_eq!(error_message("gateway down"), "gateway down");
    }

    #[test]
    fn venice_model_fields() {
        let model = json!({
            "id": "m", "context_length": 10,
            "model_spec": {
                "name": "M", "availableContextTokens": 20, "maxCompletionTokens": 5, "uncensored": true,
                "pricing": { "input": { "usd": 0.5 }, "output": { "usd": 2.0 } },
                "capabilities": { "supportsFunctionCalling": true, "supportsVision": false, "supportsReasoning": true }
            }
        });
        let info = model_info(&model).unwrap();
        assert_eq!(info.context_length, Some(20));
        assert_eq!(info.output_usd, Some(2.0));
        assert_eq!(info.uncensored, Some(true));
        let plain = model_info(&json!({ "id": "gpt" })).unwrap();
        assert_eq!(
            plain,
            ModelInfo {
                id: "gpt".into(),
                ..Default::default()
            }
        );
    }

    #[test]
    fn pictures_go_as_image_parts_of_a_user_message() {
        let request = ChatRequest {
            model: "m".into(),
            messages: vec![ChatMessage::UserImages {
                text: "The picture of the tool call c1:".into(),
                images: vec!["data:image/png;base64,iVBORw0".into()],
            }],
            tools: vec![],
            info: None,
        };
        let body = Provider::new(ProviderKind::Openrouter, "http://x", None).chat_body(&request);
        let message = &body["messages"][0];
        assert_eq!(message["role"], "user");
        assert_eq!(message["content"][0]["type"], "text");
        assert_eq!(message["content"][1]["type"], "image_url");
        assert_eq!(
            message["content"][1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0"
        );
    }

    #[test]
    fn a_status_note_goes_last_unmarked_and_leaves_the_prefix_alone() {
        let body = |note: &str| {
            Provider::new(ProviderKind::Openrouter, "http://x", None).chat_body(&ChatRequest {
                model: "anthropic/claude-sonnet-5.5".into(),
                messages: vec![
                    ChatMessage::System("stable".into()),
                    ChatMessage::User("task".into()),
                    ChatMessage::Note(note.into()),
                ],
                tools: vec![],
                info: None,
            })
        };
        let (one, two) = (body("Budget: $1 spent"), body("Budget: $2 spent"));
        assert_eq!(one["messages"][0], two["messages"][0]);
        assert_eq!(one["messages"][1], two["messages"][1]);
        assert_eq!(
            one["messages"][1]["content"][0]["cache_control"]["type"],
            "ephemeral"
        );
        assert_eq!(one["messages"][2]["role"], "user");
        assert_eq!(one["messages"][2]["content"], "Budget: $1 spent");
    }

    #[test]
    fn cache_markers_only_where_needed() {
        let request = ChatRequest {
            model: "anthropic/claude-sonnet-5.5".into(),
            messages: vec![
                ChatMessage::System("stable".into()),
                ChatMessage::User("first".into()),
                ChatMessage::Assistant {
                    text: "answer".into(),
                    tool_calls: vec![],
                    native: None,
                },
                ChatMessage::User("second".into()),
                ChatMessage::Assistant {
                    text: String::new(),
                    tool_calls: vec![ToolCall {
                        id: "c1".into(),
                        name: "read_file".into(),
                        arguments: "{}".into(),
                    }],
                    native: None,
                },
                ChatMessage::Tool {
                    call_id: "c1".into(),
                    text: "data".into(),
                },
            ],
            tools: vec![],
            info: None,
        };
        let body = Provider::new(ProviderKind::Openrouter, "http://x", None).chat_body(&request);
        let messages = body["messages"].as_array().unwrap();
        let marked: Vec<usize> = (0..messages.len())
            .filter(|i| messages[*i]["content"][0]["cache_control"]["type"] == "ephemeral")
            .collect();
        assert_eq!(marked, [0, 3], "system and the last user message");
        assert_eq!(messages[0]["content"][0]["text"], "stable");
        assert_eq!(messages[5]["content"], "data", "tool results stay plain");

        for (kind, model) in [
            (ProviderKind::Openrouter, "openai/gpt-5"),
            (ProviderKind::Anthropic, "claude-sonnet-5-5"),
            (ProviderKind::OpenaiCompatible, "claude-local"),
            (ProviderKind::Venice, "claude-opus-5-5"),
        ] {
            let body = Provider::new(kind, "http://x", None).chat_body(&ChatRequest {
                model: model.into(),
                ..request.clone()
            });
            assert_eq!(body["messages"][0]["content"], "stable", "{kind:?} {model}");
        }
    }

    #[test]
    fn cache_prices_and_writes() {
        let openrouter = json!({ "id": "anthropic/claude", "pricing": {
            "prompt": "0.000003", "completion": "0.000015",
            "input_cache_read": "0.0000003", "input_cache_write": "0.00000375" } });
        let info = model_info(&openrouter).unwrap();
        assert!((info.cache_read_usd.unwrap() - 0.3).abs() < 1e-9);
        assert!((info.cache_write_usd.unwrap() - 3.75).abs() < 1e-9);
        let venice = json!({ "id": "claude", "model_spec": { "pricing": {
            "input": { "usd": 3.0 }, "output": { "usd": 15.0 },
            "cache_input": { "usd": 0.3 }, "cache_write": { "usd": 3.75 } } } });
        assert_eq!(model_info(&venice).unwrap().cache_read_usd, Some(0.3));

        let completion = parse(&[
            r#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":"stop"}]}"#,
            r#"data: {"choices":[],"usage":{"prompt_tokens":1000,"completion_tokens":5,"prompt_tokens_details":{"cached_tokens":800,"cache_creation_input_tokens":150}}}"#,
        ])
        .unwrap();
        assert_eq!(
            (completion.cached_tokens, completion.cache_write_tokens),
            (800, 150)
        );
    }
}
