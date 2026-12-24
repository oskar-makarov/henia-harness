//! OpenAI's Responses API: the request body and the reader of its stream. Nothing is stored
//! at OpenAI (`store: false`): the whole conversation goes with every request, and reasoning
//! comes back encrypted for that.

use std::collections::BTreeMap;

use henia_protocol::{ToolCall, Usage};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::native::{self, NativeTurn, Protocol};
use crate::{ChatMessage, ChatRequest, Completion, Delta, ProviderError};

pub(crate) fn body(request: &ChatRequest, visible_reasoning: bool) -> Value {
    let tools: Vec<Value> = request
        .tools
        .iter()
        .map(|t| {
            json!({
                "type": "function",
                "name": t.name,
                "description": t.description,
                "parameters": native::object_schema(&t.parameters),
                // Strict by default here, and schemas of MCP servers are not made for it.
                "strict": false,
            })
        })
        .collect();
    let mut input: Vec<Value> = Vec::new();
    for message in &request.messages {
        match message {
            // Not `instructions`: the newer models put those after the conversation, where
            // they are never cached.
            ChatMessage::System(text) => {
                input.push(json!({ "role": "developer", "content": text }))
            }
            ChatMessage::User(text) | ChatMessage::Note(text) => {
                input.push(json!({ "role": "user", "content": text }))
            }
            ChatMessage::Tool { call_id, text } => input.push(json!({
                "type": "function_call_output",
                "call_id": native::call_id(call_id),
                "output": text,
            })),
            ChatMessage::UserImages { text, images } => {
                let mut parts = vec![json!({ "type": "input_text", "text": text })];
                parts.extend(
                    images
                        .iter()
                        .map(|url| json!({ "type": "input_image", "image_url": url })),
                );
                input.push(json!({ "role": "user", "content": parts }));
            }
            ChatMessage::Assistant {
                text,
                tool_calls,
                native,
            } => {
                let kept = native.as_ref().filter(|turn| {
                    turn.protocol == Protocol::Responses && turn.model == request.model
                });
                if let Some(turn) = kept {
                    input.extend(turn.items.iter().cloned());
                    continue;
                }
                if !text.is_empty() {
                    input.push(json!({ "role": "assistant", "content": text }));
                }
                input.extend(tool_calls.iter().map(|call| {
                    json!({
                        "type": "function_call",
                        "call_id": native::call_id(&call.id),
                        "name": call.name,
                        "arguments": call.arguments,
                    })
                }));
            }
        }
    }
    let mut body = json!({
        "model": request.model,
        "input": input,
        "stream": true,
        "store": false,
        "prompt_cache_key": cache_key(request),
    });
    if !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if visible_reasoning && reasons(&request.model) {
        body["reasoning"] = json!({ "summary": "auto" });
    }
    body
}

/// Requests that start alike go to the same cache. The key is a digest of the system prompt.
fn cache_key(request: &ChatRequest) -> String {
    let mut hash = Sha256::new();
    for message in &request.messages {
        if let ChatMessage::System(text) = message {
            hash.update(text.as_bytes());
        }
    }
    let digest: String = hash
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("henia-{digest}")
}

/// `gpt-5` and later, and the `o` models. The model list carries nothing but names.
fn reasons(model: &str) -> bool {
    major(model, "gpt-").is_some_and(|n| n >= 5) && !model.contains("-chat")
        || major(model, "o").is_some()
}

/// Whether the model sees pictures, by its name; `None` for a name that says nothing.
pub(crate) fn sees_images(model: &str) -> Option<bool> {
    if model.starts_with("gpt-3") || model.starts_with("o1-mini") || model.starts_with("o3-mini") {
        return Some(false);
    }
    let known = model.starts_with("gpt-4o")
        || model.starts_with("gpt-4.1")
        || model.starts_with("gpt-4-turbo")
        || major(model, "gpt-").is_some_and(|n| n >= 5)
        || major(model, "o").is_some();
    known.then_some(true)
}

fn major(model: &str, prefix: &str) -> Option<u32> {
    let rest = model.strip_prefix(prefix)?;
    let end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

/// Models OpenAI serves over Chat Completions only.
pub(crate) fn chat_only(model: &str) -> bool {
    ["-search-preview", "-search-api", "-audio"]
        .iter()
        .any(|part| model.contains(part))
}

#[derive(Default)]
pub(crate) struct Parser {
    completion: Completion,
    /// Finished output items by their index.
    items: BTreeMap<u64, Value>,
    /// The last event: `completed` or `incomplete` with its reason.
    ended: Option<Option<String>>,
}

impl Parser {
    pub fn done(&self) -> bool {
        self.ended.is_some()
    }

    pub fn event(
        &mut self,
        event: &Value,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<(), ProviderError> {
        let part = event["delta"].as_str().unwrap_or_default();
        match event["type"].as_str().unwrap_or_default() {
            "response.output_item.added" if event["item"]["type"] == "message" => {
                self.text(native::gap(&self.completion.text), on_delta);
            }
            "response.output_text.delta" | "response.refusal.delta" => self.text(part, on_delta),
            "response.reasoning_summary_part.added" => {
                self.reasoning(native::gap(&self.completion.reasoning), on_delta);
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                self.reasoning(part, on_delta);
            }
            "response.output_item.done" => {
                let index = event["output_index"].as_u64().unwrap_or(0);
                self.items.insert(index, event["item"].clone());
            }
            "response.completed" => {
                self.usage(&event["response"]["usage"]);
                self.ended = Some(None);
            }
            "response.incomplete" => {
                self.usage(&event["response"]["usage"]);
                let reason = event["response"]["incomplete_details"]["reason"].as_str();
                self.ended = Some(Some(reason.unwrap_or("unknown").to_string()));
            }
            "response.failed" => return Err(failure(&event["response"]["error"])),
            // The reference shows the fields at the top, the API has sent them nested too.
            "error" if event["error"].is_object() => return Err(failure(&event["error"])),
            "error" => return Err(failure(event)),
            _ => {}
        }
        Ok(())
    }

    fn text(&mut self, text: &str, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) {
        if !text.is_empty() {
            self.completion.text.push_str(text);
            on_delta(Delta::Text(text));
        }
    }

    fn reasoning(&mut self, text: &str, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) {
        if !text.is_empty() {
            self.completion.reasoning.push_str(text);
            on_delta(Delta::Reasoning(text));
        }
    }

    /// Cached and written tokens are part of the input, reasoning is part of the output.
    fn usage(&mut self, usage: &Value) {
        if !usage.is_object() {
            return;
        }
        let input = &usage["input_tokens_details"];
        self.completion.cached_tokens = native::count(&input["cached_tokens"]);
        self.completion.cache_write_tokens = native::count(&input["cache_write_tokens"]);
        self.completion.usage = Some(Usage {
            prompt_tokens: native::count(&usage["input_tokens"]),
            completion_tokens: native::count(&usage["output_tokens"]),
            reasoning_tokens: native::count(&usage["output_tokens_details"]["reasoning_tokens"]),
        });
    }

    pub fn finish(mut self, body: &Value) -> Result<Completion, ProviderError> {
        let Some(cut) = self.ended.take() else {
            return Err(ProviderError::StreamInterrupted);
        };
        if cut.as_deref() == Some("content_filter") {
            return Err(ProviderError::Api(
                "the answer was stopped by the content filter".into(),
            ));
        }
        for item in self.items.values() {
            if item["type"] != "function_call" {
                continue;
            }
            let mut arguments = item["arguments"].as_str().unwrap_or_default().to_string();
            if cut.is_some() {
                arguments = native::cut_arguments(arguments);
            }
            self.completion.tool_calls.push(ToolCall {
                id: item["call_id"].as_str().unwrap_or_default().to_string(),
                name: item["name"].as_str().unwrap_or_default().to_string(),
                arguments,
            });
        }
        // An answer that was cut may lack the item its reasoning belongs to.
        if cut.is_none() {
            let items: Vec<Value> = self
                .items
                .into_values()
                .filter(|item| {
                    matches!(
                        item["type"].as_str(),
                        Some("reasoning" | "message" | "function_call")
                    )
                })
                .collect();
            if !items.is_empty() {
                self.completion.native = Some(NativeTurn {
                    protocol: Protocol::Responses,
                    model: body["model"].as_str().unwrap_or_default().to_string(),
                    items,
                    prefix: String::new(),
                    provider_id: String::new(),
                    note: None,
                });
            }
        }
        Ok(self.completion)
    }
}

fn failure(error: &Value) -> ProviderError {
    let message = error["message"].as_str().unwrap_or("no details");
    native::stream_error(
        error["code"].as_str().unwrap_or_default(),
        message.to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_name_says() {
        for model in ["gpt-5", "gpt-6.3-astra", "o3", "o4-mini"] {
            assert!(reasons(model), "{model}");
        }
        for model in ["gpt-4o", "gpt-4.1-mini", "gpt-5-chat-latest", "omni-x"] {
            assert!(!reasons(model), "{model}");
        }
        assert_eq!(sees_images("gpt-4o-mini"), Some(true));
        assert_eq!(sees_images("o3-mini"), Some(false));
        assert_eq!(sees_images("something"), None);
        assert!(chat_only("gpt-4o-search-preview"));
    }
}
