//! What the native APIs of OpenAI (Responses) and Anthropic (Messages) have in common:
//! when they are used, and the answers kept as the provider sent them.
//!
//! Both APIs return blocks only the provider can read: signed thinking (Anthropic) and
//! encrypted reasoning items (OpenAI). They have to come back unchanged between tool calls,
//! or the model loses its reasoning. A [`NativeTurn`] holds one whole answer, and the
//! request builders use it only where it still fits; everywhere else the answer is written
//! again from its text and tool calls.

use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::ProviderError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    /// `/chat/completions`, which every other server speaks.
    ChatCompletions,
    /// OpenAI `/responses`.
    Responses,
    /// Anthropic `/messages`.
    Messages,
}

/// One answer as the provider sent it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NativeTurn {
    pub protocol: Protocol,
    /// The model the request asked for. Another model cannot read the blocks.
    pub model: String,
    /// Content blocks (Messages) or output items (Responses), in order and unchanged.
    pub items: Vec<Value>,
    /// Messages: fingerprint of everything sent before the answer, see [`Prefix`].
    #[serde(default)]
    pub prefix: String,
    /// Filled in by the caller: the connection that answered, and the status note at the end
    /// of the request. The note is part of what the thinking is signed for, so it is
    /// repeated before the answer.
    #[serde(default)]
    pub provider_id: String,
    #[serde(default)]
    pub note: Option<String>,
}

/// The native API behind an address. Only the providers' own hosts: a proxy or a gateway may
/// know `/chat/completions` alone, and connections made earlier must go on working.
pub(crate) fn protocol_of(base_url: &str) -> Protocol {
    #[cfg(feature = "mock")]
    if let Some(protocol) = crate::mock::native_protocol(base_url) {
        return protocol;
    }
    let host = reqwest::Url::parse(base_url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default();
    // `us.api.openai.com` and the like keep the data in a region.
    if host == "api.openai.com" || host.ends_with(".api.openai.com") {
        Protocol::Responses
    } else if host == "api.anthropic.com" {
        Protocol::Messages
    } else {
        Protocol::ChatCompletions
    }
}

/// A running fingerprint of a Messages request: the system prompt, the set of tools and the
/// messages, without thinking blocks and cache marks. The signature of a thinking block holds
/// only while all of this stays as it was, and a request that breaks it is refused.
#[derive(Clone)]
pub(crate) struct Prefix(Sha256);

impl Prefix {
    pub fn new(body: &Value) -> Self {
        let mut prefix = Self(Sha256::new());
        for block in body["system"].as_array().into_iter().flatten() {
            prefix.block("system", block);
        }
        // The order of the tools does not count for the provider.
        let mut tools: Vec<String> = body["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        tools.sort();
        for tool in tools {
            prefix.add("tool", &tool);
        }
        prefix
    }

    fn add(&mut self, role: &str, text: &str) {
        for part in [role, text] {
            self.0.update((part.len() as u64).to_le_bytes());
            self.0.update(part.as_bytes());
        }
    }

    fn block(&mut self, role: &str, block: &Value) {
        let mut block = block.clone();
        if let Some(fields) = block.as_object_mut() {
            fields.remove("cache_control");
        }
        self.add(role, &block.to_string());
    }

    pub fn blocks(&mut self, role: &str, blocks: &[Value]) {
        for block in blocks {
            if !matches!(
                block["type"].as_str(),
                Some("thinking" | "redacted_thinking")
            ) {
                self.block(role, block);
            }
        }
    }

    pub fn digest(&self) -> String {
        self.0
            .clone()
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// The fingerprint of a whole request.
    pub fn of(body: &Value) -> String {
        let mut prefix = Self::new(body);
        for message in body["messages"].as_array().into_iter().flatten() {
            let role = message["role"].as_str().unwrap_or_default();
            if let Some(blocks) = message["content"].as_array() {
                prefix.blocks(role, blocks);
            }
        }
        prefix.digest()
    }
}

/// Tool schemas of MCP servers are arbitrary. Both APIs want an object with `properties` at
/// the top and refuse the whole request over a combination of schemas there.
pub(crate) fn object_schema(parameters: &Value) -> Value {
    let mut schema = parameters.as_object().cloned().unwrap_or_default();
    for key in ["oneOf", "anyOf", "allOf"] {
        schema.remove(key);
    }
    schema.insert("type".into(), json!("object"));
    if !schema.get("properties").is_some_and(Value::is_object) {
        schema.insert("properties".into(), json!({}));
    }
    Value::Object(schema)
}

/// The id of a tool call in a form both APIs take: letters, digits, `_` and `-`, at most 64.
/// Ids of another provider may be neither.
pub(crate) fn call_id(id: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !id.is_empty() && id.len() <= 64 && id.chars().all(plain) {
        return id.to_string();
    }
    let digest = Sha256::digest(id.as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("call_{hex}")
}

/// The arguments of a call that was cut off must not pass for a call without arguments.
pub(crate) fn cut_arguments(arguments: String) -> String {
    match serde_json::from_str::<Value>(&arguments) {
        Ok(_) => arguments,
        Err(_) if arguments.trim().is_empty() => "{".into(),
        Err(_) => arguments,
    }
}

/// The provider refused blocks of an earlier answer: they belong to another conversation,
/// another key or were changed. Without them the request goes through.
pub fn rejects_native_turns(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    (reason.contains("thinking")
        && (reason.contains("signature") || reason.contains("cannot be modified")))
        || (reason.contains("encrypted")
            && (reason.contains("content") || reason.contains("reasoning")))
        || reason.contains("without its required following item")
        // An item taken for a reference to one stored at OpenAI, where nothing is stored.
        || (reason.contains("item") && reason.contains("not found"))
}

/// Models that refused the request for visible reasoning, for as long as Henia runs. A
/// model list does not always say who takes it (OpenAI's never does, and it wants a verified
/// organization for some models).
static NO_REASONING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

fn reasoning_key(base_url: &str, model: &str) -> String {
    format!("{base_url} {model}")
}

pub(crate) fn reasoning_refused(base_url: &str, model: &str) -> bool {
    NO_REASONING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_ref()
        .is_some_and(|set| set.contains(&reasoning_key(base_url, model)))
}

pub(crate) fn refuse_reasoning(base_url: &str, model: &str) {
    NO_REASONING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert(reasoning_key(base_url, model));
}

/// Whether the error is about the reasoning settings of the request, not about blocks of
/// earlier answers.
pub(crate) fn rejects_reasoning(error: &ProviderError) -> bool {
    let ProviderError::BadRequest(reason) = error else {
        return false;
    };
    let reason_text = reason.to_ascii_lowercase();
    !rejects_native_turns(reason)
        && [
            "adaptive",
            "reasoning.",
            "reasoning summar",
            "thinking.type",
        ]
        .iter()
        .any(|word| reason_text.contains(word))
}

/// An error the provider sent inside a stream that had started, by its type or code.
pub(crate) fn stream_error(code: &str, message: String) -> ProviderError {
    match code {
        "overloaded_error" => ProviderError::Http {
            status: 529,
            message,
        },
        "api_error" | "server_error" | "server_is_overloaded" => ProviderError::Http {
            status: 500,
            message,
        },
        "rate_limit_error" | "rate_limit_exceeded" | "slow_down" => ProviderError::RateLimited {
            message,
            reset_at: None,
        },
        "insufficient_quota" | "billing_error" => ProviderError::NoBalance,
        "authentication_error" => ProviderError::Auth,
        _ => ProviderError::Api(message),
    }
}

/// A paragraph break between two blocks of the same kind.
pub(crate) fn gap(so_far: &str) -> &'static str {
    if so_far.is_empty() || so_far.ends_with('\n') {
        ""
    } else {
        "\n\n"
    }
}

pub(crate) fn count(value: &Value) -> u32 {
    value.as_u64().unwrap_or(0).min(u64::from(u32::MAX)) as u32
}
