//! Anthropic's Messages API: the request body and the reader of its stream.

use std::collections::BTreeMap;

use henia_protocol::{ModelInfo, ToolCall, Usage};
use serde_json::{json, Map, Value};

use crate::native::{self, NativeTurn, Prefix, Protocol};
use crate::{error_message, ChatMessage, ChatRequest, Completion, Delta, ProviderError};

pub(crate) const VERSION: &str = "2023-06-01";

/// `max_tokens` is required. A limit, not a goal: only what is written is billed.
const MAX_TOKENS: u32 = 64_000;

pub(crate) fn body(request: &ChatRequest, visible_reasoning: bool) -> Value {
    let info = request.info.as_ref();
    let limit = info
        .and_then(|m| m.max_completion_tokens)
        .filter(|n| *n > 0)
        .map_or(MAX_TOKENS, |n| n.min(MAX_TOKENS));
    let mut body = json!({ "model": request.model, "max_tokens": limit, "stream": true });
    if visible_reasoning && adaptive_thinking(&request.model, info) {
        // Without `display` the newer models send thinking blocks with empty text.
        body["thinking"] = json!({ "type": "adaptive", "display": "summarized" });
    }
    let system: Vec<Value> = request
        .messages
        .iter()
        .filter_map(|m| match m {
            ChatMessage::System(text) if !text.trim().is_empty() => Some(text_block(text)),
            _ => None,
        })
        .collect();
    if !system.is_empty() {
        body["system"] = Value::Array(system);
    }
    if !request.tools.is_empty() {
        let tools = request.tools.iter().map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "input_schema": native::object_schema(&t.parameters),
            })
        });
        body["tools"] = tools.collect();
    }
    let prefix = Prefix::new(&body);
    let messages = messages(request, prefix);
    body["messages"] = Value::Array(messages);
    let notes = request
        .messages
        .iter()
        .rev()
        .take_while(|m| matches!(m, ChatMessage::Note(_)))
        .count();
    mark_cache(&mut body, notes);
    body
}

/// The history, with neighbours of one role in one message as the API wants them.
fn messages(request: &ChatRequest, mut prefix: Prefix) -> Vec<Value> {
    let mut list: Vec<Value> = Vec::new();
    let mut push = |prefix: &mut Prefix, role: &str, blocks: Vec<Value>| {
        if blocks.is_empty() {
            return;
        }
        prefix.blocks(role, &blocks);
        match list.last_mut() {
            Some(last) if last["role"] == role => {
                if let Some(content) = last["content"].as_array_mut() {
                    content.extend(blocks);
                }
            }
            _ => list.push(json!({ "role": role, "content": blocks })),
        }
    };
    for message in &request.messages {
        match message {
            ChatMessage::System(_) => {}
            ChatMessage::User(text) | ChatMessage::Note(text) => {
                if !text.trim().is_empty() {
                    push(&mut prefix, "user", vec![text_block(text)]);
                }
            }
            ChatMessage::Tool { call_id, text } => {
                let id = native::call_id(call_id);
                let result = json!({ "type": "tool_result", "tool_use_id": id, "content": text });
                push(&mut prefix, "user", vec![result]);
            }
            ChatMessage::UserImages { text, images } => {
                let mut blocks = vec![text_block(text)];
                blocks.extend(images.iter().map(|url| image_block(url)));
                push(&mut prefix, "user", blocks);
            }
            ChatMessage::Assistant {
                text,
                tool_calls,
                native,
            } => {
                let kept = native.as_ref().filter(|turn| {
                    turn.protocol == Protocol::Messages
                        && turn.model == request.model
                        && turn.prefix == prefix.digest()
                });
                let blocks = match kept {
                    Some(turn) => turn.items.clone(),
                    None => plain_answer(text, tool_calls),
                };
                push(&mut prefix, "assistant", blocks);
            }
        }
    }
    // The newer models refuse a conversation that ends with their own words.
    let last = request.messages.last();
    if matches!(last, Some(ChatMessage::Assistant { .. })) {
        push(&mut prefix, "user", vec![text_block("Continue.")]);
    }
    list
}

fn plain_answer(text: &str, tool_calls: &[ToolCall]) -> Vec<Value> {
    let mut blocks = Vec::new();
    if !text.trim().is_empty() {
        blocks.push(text_block(text));
    }
    blocks.extend(tool_calls.iter().map(|call| {
        json!({
            "type": "tool_use",
            "id": native::call_id(&call.id),
            "name": call.name,
            "input": input_of(&call.arguments),
        })
    }));
    blocks
}

/// The API takes only an object. Broken arguments were answered with an error already.
fn input_of(arguments: &str) -> Value {
    serde_json::from_str::<Map<String, Value>>(arguments)
        .map(Value::Object)
        .unwrap_or_else(|_| json!({}))
}

fn text_block(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

fn image_block(url: &str) -> Value {
    let inline = url
        .strip_prefix("data:")
        .and_then(|rest| rest.split_once(";base64,"));
    let source = match inline {
        Some((media_type, data)) => {
            json!({ "type": "base64", "media_type": media_type, "data": data })
        }
        None => json!({ "type": "url", "url": url }),
    };
    json!({ "type": "image", "source": source })
}

/// Marks the end of the tools and the system prompt, the end of the conversation without the
/// status note, and the end of the user message before that: a step with many parallel calls
/// adds more blocks than the search for an earlier entry looks back.
fn mark_cache(body: &mut Value, notes: usize) {
    let mark = |block: Option<&mut Value>| {
        if let Some(block) = block {
            block["cache_control"] = json!({ "type": "ephemeral" });
        }
    };
    mark(body["system"].as_array_mut().and_then(|s| s.last_mut()));
    let Some(messages) = body["messages"].as_array_mut() else {
        return;
    };
    let mut users = messages.iter_mut().rev().filter(|m| m["role"] == "user");
    if let Some(blocks) = users.next().and_then(|m| m["content"].as_array_mut()) {
        let stable = blocks.len().saturating_sub(notes);
        mark(blocks[..stable].last_mut());
    }
    mark(
        users
            .next()
            .and_then(|m| m["content"].as_array_mut())
            .and_then(|blocks| blocks.last_mut()),
    );
}

/// Whether the model takes `thinking: adaptive`. The model list says it; a list loaded by an
/// earlier Henia does not, then the version in the name decides (Claude 4.6 and later).
fn adaptive_thinking(model: &str, info: Option<&ModelInfo>) -> bool {
    if let Some(known) = info.and_then(|m| m.supports_reasoning) {
        return known;
    }
    let mut parts = model.trim_start_matches("claude-").split('-');
    let family = parts.next().unwrap_or_default();
    if !model.starts_with("claude-") || !family.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    let mut number = || parts.next().filter(|p| p.len() <= 2)?.parse::<u32>().ok();
    let major = number();
    let minor = number().unwrap_or(0);
    major.is_some_and(|major| (major, minor) >= (4, 6))
}

#[derive(Default)]
pub(crate) struct Parser {
    completion: Completion,
    /// Blocks by their index, and the arguments of tool calls as text.
    blocks: BTreeMap<u64, Value>,
    arguments: BTreeMap<u64, String>,
    input: u32,
    stop_reason: Option<String>,
    refusal: Option<String>,
    done: bool,
}

impl Parser {
    pub fn done(&self) -> bool {
        self.done
    }

    pub fn event(
        &mut self,
        event: &Value,
        on_delta: &mut (dyn FnMut(Delta<'_>) + Send),
    ) -> Result<(), ProviderError> {
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str().unwrap_or_default() {
            "message_start" => self.usage(&event["message"]["usage"]),
            "content_block_start" => {
                let block = event["content_block"].clone();
                match block["type"].as_str() {
                    Some("text") => {
                        self.text(native::gap(&self.completion.text), on_delta);
                        self.text(block["text"].as_str().unwrap_or_default(), on_delta);
                    }
                    Some("thinking") => {
                        let text = block["thinking"].as_str().unwrap_or_default().to_string();
                        self.reasoning(index, &text, on_delta);
                    }
                    _ => {}
                }
                self.blocks.insert(index, block);
            }
            "content_block_delta" => self.delta(index, &event["delta"], on_delta),
            "message_delta" => {
                self.usage(&event["usage"]);
                if let Some(reason) = event["delta"]["stop_reason"].as_str() {
                    self.stop_reason = Some(reason.to_string());
                }
                let details = &event["delta"]["stop_details"];
                self.refusal = details["explanation"]
                    .as_str()
                    .or_else(|| details["category"].as_str())
                    .map(str::to_string);
            }
            "message_stop" => self.done = true,
            "error" => {
                let code = event["error"]["type"].as_str().unwrap_or_default();
                return Err(native::stream_error(
                    code,
                    error_message(&event.to_string()),
                ));
            }
            // `ping`, `content_block_stop` and whatever is added later.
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

    fn reasoning(&mut self, index: u64, text: &str, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) {
        if text.is_empty() {
            return;
        }
        // The first words of a further thinking block start a new paragraph.
        let first = self
            .blocks
            .get(&index)
            .is_none_or(|b| b["thinking"].as_str().unwrap_or_default().is_empty());
        let gap = if first {
            native::gap(&self.completion.reasoning)
        } else {
            ""
        };
        for part in [gap, text] {
            if !part.is_empty() {
                self.completion.reasoning.push_str(part);
                on_delta(Delta::Reasoning(part));
            }
        }
    }

    fn delta(&mut self, index: u64, delta: &Value, on_delta: &mut (dyn FnMut(Delta<'_>) + Send)) {
        let (field, value) = match delta["type"].as_str() {
            Some("text_delta") => ("text", &delta["text"]),
            Some("thinking_delta") => ("thinking", &delta["thinking"]),
            Some("signature_delta") => ("signature", &delta["signature"]),
            Some("input_json_delta") => {
                let part = delta["partial_json"].as_str().unwrap_or_default();
                self.arguments.entry(index).or_default().push_str(part);
                return;
            }
            _ => return,
        };
        let part = value.as_str().unwrap_or_default();
        match field {
            "text" => self.text(part, on_delta),
            "thinking" => self.reasoning(index, part, on_delta),
            _ => {}
        }
        if let Some(block) = self.blocks.get_mut(&index) {
            let so_far = block[field].as_str().unwrap_or_default();
            block[field] = json!(format!("{so_far}{part}"));
        }
    }

    /// `input_tokens` is only what the cache did not cover. Henia counts the whole prompt.
    /// The counts are running totals, and a later event may leave some of them out.
    fn usage(&mut self, usage: &Value) {
        if !usage.is_object() {
            return;
        }
        let set = |slot: &mut u32, value: &Value| {
            if value.is_u64() {
                *slot = native::count(value);
            }
        };
        set(&mut self.input, &usage["input_tokens"]);
        set(
            &mut self.completion.cached_tokens,
            &usage["cache_read_input_tokens"],
        );
        set(
            &mut self.completion.cache_write_tokens,
            &usage["cache_creation_input_tokens"],
        );
        let total = self.completion.usage.get_or_insert_with(Usage::default);
        set(&mut total.completion_tokens, &usage["output_tokens"]);
        set(
            &mut total.reasoning_tokens,
            &usage["output_tokens_details"]["thinking_tokens"],
        );
        total.prompt_tokens = self
            .input
            .saturating_add(self.completion.cached_tokens)
            .saturating_add(self.completion.cache_write_tokens);
    }

    pub fn finish(mut self, body: &Value) -> Result<Completion, ProviderError> {
        let Some(stop_reason) = self.stop_reason.take().filter(|_| self.done) else {
            return Err(ProviderError::StreamInterrupted);
        };
        if stop_reason == "refusal" {
            let why = self.refusal.map(|r| format!(" ({r})")).unwrap_or_default();
            return Err(ProviderError::Api(format!(
                "the model declined to answer{why}"
            )));
        }
        let called = stop_reason == "tool_use";
        for (index, block) in &mut self.blocks {
            if block["type"] != "tool_use" {
                continue;
            }
            let mut arguments = self.arguments.remove(index).unwrap_or_default();
            if arguments.is_empty() && block["input"].as_object().is_some_and(|i| !i.is_empty()) {
                arguments = block["input"].to_string();
            }
            if !called {
                arguments = native::cut_arguments(arguments);
            }
            block["input"] = input_of(&arguments);
            self.completion.tool_calls.push(ToolCall {
                id: block["id"].as_str().unwrap_or_default().to_string(),
                name: block["name"].as_str().unwrap_or_default().to_string(),
                arguments,
            });
        }
        // The API refuses a text block without text when it comes back.
        let items: Vec<Value> = self
            .blocks
            .into_values()
            .filter(|b| b["type"] != "text" || !b["text"].as_str().unwrap_or("").trim().is_empty())
            .collect();
        if !items.is_empty() {
            self.completion.native = Some(NativeTurn {
                protocol: Protocol::Messages,
                model: body["model"].as_str().unwrap_or_default().to_string(),
                items,
                prefix: Prefix::of(body),
                provider_id: String::new(),
                note: None,
            });
        }
        Ok(self.completion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_thinking_by_name_when_the_list_does_not_say() {
        for model in ["claude-opus-5-6", "claude-sonnet-4-6", "claude-fable-5"] {
            assert!(adaptive_thinking(model, None), "{model}");
        }
        for model in [
            "claude-haiku-4-5-20251001",
            "claude-opus-4-20250514",
            "claude-3-5-sonnet-20241022",
            "other",
        ] {
            assert!(!adaptive_thinking(model, None), "{model}");
        }
        let info = ModelInfo {
            supports_reasoning: Some(false),
            ..Default::default()
        };
        assert!(!adaptive_thinking("claude-opus-5-6", Some(&info)));
    }
}
