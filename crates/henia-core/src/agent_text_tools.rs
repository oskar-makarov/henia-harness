//! Tool calls written as text, for models without working function calling.
//!
//! The tools are described in the system message and the model answers with
//! `<tool_call>{"name": "...", "arguments": {...}}</tool_call>`, one tag per call. It is the
//! format Hermes, Qwen and many other open models are trained on, the tags are easy to spot
//! in a stream, and JSON inside them carries any arguments. Results go back as user messages
//! in `<tool_result>` tags.

use henia_protocol::{Message, PromptBlock, Role, ToolCall, ToolCallMode, ToolCallModeRule};
use henia_provider::{ChatMessage, ToolDef};
use serde_json::{json, Value};

use crate::store::Store;

pub(crate) const OPEN: &str = "<tool_call>";
pub(crate) const CLOSE: &str = "</tool_call>";
/// The name of a call that could not be read. Running it returns the error to the model.
pub(crate) const INVALID: &str = "invalid_tool_call";
const MODES: &str = "tool_call_modes";

pub(crate) fn modes(store: &Store) -> Vec<ToolCallModeRule> {
    store.json_setting(MODES).ok().flatten().unwrap_or_default()
}

pub(crate) fn set_mode(
    store: &Store,
    provider_id: &str,
    model: Option<&str>,
    mode: Option<ToolCallMode>,
) -> Result<(), String> {
    let mut rules = modes(store);
    rules.retain(|r| !(r.provider_id == provider_id && r.model.as_deref() == model));
    if let Some(mode) = mode {
        rules.push(ToolCallModeRule {
            provider_id: provider_id.to_string(),
            model: model.map(str::to_string),
            mode,
        });
    }
    store.set_json_setting(MODES, &rules)
}

/// The model's own choice, else its provider's, else `auto`.
pub(crate) fn mode_for(rules: &[ToolCallModeRule], provider_id: &str, model: &str) -> ToolCallMode {
    let find = |model: Option<&str>| {
        rules
            .iter()
            .find(|r| r.provider_id == provider_id && r.model.as_deref() == model)
            .map(|r| r.mode)
    };
    find(Some(model)).or_else(|| find(None)).unwrap_or_default()
}

/// Whether a 400 from the provider is about the tools, rather than the model name or the
/// messages: "tools are not supported", "function calling is not enabled", "tool_choice".
pub(crate) fn rejects_tools(reason: &str) -> bool {
    let reason = reason.to_ascii_lowercase();
    ["tool", "function"]
        .iter()
        .any(|word| reason.contains(word))
}

/// The tools block of the system message in text mode.
pub(crate) fn prompt_block(tools: &[ToolDef]) -> PromptBlock {
    PromptBlock {
        id: "tools".into(),
        title: "Tools (text mode)".into(),
        source: None,
        text: system_block(tools),
    }
}

/// Whether every tag is a sound call of a tool the request offered in its `tools` field.
pub(crate) fn all_known(parsed: &[Parsed], body: &Value) -> bool {
    let offered: Vec<&str> = body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["function"]["name"].as_str())
        .collect();
    !parsed.is_empty()
        && parsed
            .iter()
            .all(|p| matches!(p, Parsed::Call { name, .. } if offered.contains(&name.as_str())))
}

/// The block added to the system message in text mode.
pub(crate) fn system_block(tools: &[ToolDef]) -> String {
    let mut text = String::from(
        "# Tools\n\nYou can call the tools below. To call one, write a tag with a JSON object \
         holding the tool's name and its arguments, exactly like this:\n\n\
         <tool_call>\n{\"name\": \"tool_name\", \"arguments\": {\"argument\": \"value\"}}\n</tool_call>\n\n\
         Write one tag per call; several tags in one answer run in order. The JSON must be valid. \
         After your calls, stop and wait: the results come back in <tool_result> tags in the next \
         message. Never write <tool_result> tags yourself. When no tool is needed, answer normally \
         without tags.\n\nAvailable tools:\n",
    );
    for tool in tools {
        text.push_str(&format!(
            "\n## {}\n{}\nArguments (JSON schema): {}\n",
            tool.name, tool.description, tool.parameters
        ));
    }
    text
}

/// Holds back the call tags of a streamed answer, so that the user sees the text around
/// them and the calls as tool blocks, never the raw tags.
#[derive(Default)]
pub(crate) struct StreamFilter {
    /// Text not shown yet: a possible start of a tag, or the inside of one.
    held: String,
    inside: bool,
}

impl StreamFilter {
    /// The part of `chunk` that can be shown now.
    pub(crate) fn push(&mut self, chunk: &str) -> String {
        self.held.push_str(chunk);
        let mut shown = String::new();
        loop {
            if self.inside {
                match self.held.find(CLOSE) {
                    Some(end) => {
                        self.held.drain(..end + CLOSE.len());
                        self.inside = false;
                    }
                    None => return shown,
                }
            } else {
                match self.held.find(OPEN) {
                    Some(start) => {
                        shown.push_str(&self.held[..start]);
                        self.held.drain(..start + OPEN.len());
                        self.inside = true;
                    }
                    None => {
                        // Keep back only what could still become the opening tag.
                        let keep = partial_prefix(&self.held, OPEN);
                        let cut = self.held.len() - keep;
                        shown.push_str(&self.held[..cut]);
                        self.held.drain(..cut);
                        return shown;
                    }
                }
            }
        }
    }

    /// What is left at the end of the answer: text that only looked like a tag. An
    /// unclosed call stays hidden; the parser reads it.
    pub(crate) fn finish(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        if self.inside {
            String::new()
        } else {
            held
        }
    }
}

/// The length of the longest end of `text` that is a start of `tag`.
fn partial_prefix(text: &str, tag: &str) -> usize {
    (1..tag.len().min(text.len() + 1))
        .rev()
        .find(|&n| {
            text.is_char_boundary(text.len() - n) && tag.starts_with(&text[text.len() - n..])
        })
        .unwrap_or(0)
}

/// A call read from the text: the name and arguments, or why it could not be read.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Parsed {
    Call { name: String, arguments: String },
    Invalid { raw: String, error: String },
}

/// The text without the tags, and the calls in order. A tag left open at the end runs to
/// the end of the text.
pub(crate) fn parse(text: &str) -> (String, Vec<Parsed>) {
    let mut visible = String::new();
    let mut calls = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        visible.push_str(&rest[..start]);
        let after = &rest[start + OPEN.len()..];
        let (inner, next) = match after.find(CLOSE) {
            Some(end) => (&after[..end], &after[end + CLOSE.len()..]),
            None => (after, ""),
        };
        calls.push(parse_call(inner));
        rest = next;
    }
    visible.push_str(rest);
    (visible.trim().to_string(), calls)
}

fn parse_call(inner: &str) -> Parsed {
    let raw = inner.trim();
    // Some models wrap the JSON in a code fence.
    let body = raw
        .strip_prefix("```json")
        .or_else(|| raw.strip_prefix("```"))
        .map(|b| b.trim_end().trim_end_matches("```"))
        .unwrap_or(raw)
        .trim();
    let invalid = |error: String| Parsed::Invalid {
        raw: raw.to_string(),
        error,
    };
    let value: Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(first) => match serde_json::from_str(&without_trailing_commas(body)) {
            Ok(value) => value,
            Err(_) => return invalid(format!("the JSON inside the tag is not valid ({first})")),
        },
    };
    let Some(name) = value["name"].as_str().filter(|n| !n.is_empty()) else {
        return invalid("the object has no \"name\" of a tool".into());
    };
    let arguments = match value
        .get("arguments")
        .or_else(|| value.get("parameters"))
        .cloned()
        .unwrap_or(json!({}))
    {
        // Arguments sent as a JSON string, as in the native format.
        Value::String(text) => match serde_json::from_str::<Value>(&text) {
            Ok(Value::Object(object)) => Value::Object(object).to_string(),
            _ => return invalid("\"arguments\" must be a JSON object".into()),
        },
        Value::Object(object) => Value::Object(object).to_string(),
        Value::Null => "{}".into(),
        _ => return invalid("\"arguments\" must be a JSON object".into()),
    };
    Parsed::Call {
        name: name.to_string(),
        arguments,
    }
}

/// `{"a": 1,}` to `{"a": 1}`, outside strings.
fn without_trailing_commas(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut in_string = false;
    let mut escaped = false;
    for (i, &c) in chars.iter().enumerate() {
        if in_string {
            out.push(c);
            match c {
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => in_string = false,
                _ => {}
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        }
        if c == ',' {
            let next = chars[i + 1..].iter().find(|c| !c.is_whitespace());
            if matches!(next, Some('}') | Some(']')) {
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// A parsed call as the session keeps it.
pub(crate) fn to_call(parsed: Parsed, id: String) -> ToolCall {
    match parsed {
        Parsed::Call { name, arguments } => ToolCall {
            id,
            name,
            arguments,
        },
        Parsed::Invalid { raw, error } => ToolCall {
            id,
            name: INVALID.into(),
            arguments: json!({ "error": error, "raw": raw }).to_string(),
        },
    }
}

/// What the model reads when a call could not be parsed.
pub(crate) fn invalid_result(arguments: &str) -> String {
    let value: Value = serde_json::from_str(arguments).unwrap_or_default();
    format!(
        "Your tool call could not be read: {}. Write it again as <tool_call>{{\"name\": \"...\", \"arguments\": {{...}}}}</tool_call> with valid JSON.",
        value["error"].as_str().unwrap_or("unknown error")
    )
}

/// The history for a model in text mode: calls written back as tags, results as user
/// messages. Results that follow one another go in one message.
pub(crate) fn history(
    messages: &[Message],
    result_text: impl Fn(&Message) -> String,
) -> Vec<ChatMessage> {
    let mut chat: Vec<ChatMessage> = Vec::with_capacity(messages.len());
    let mut names: Vec<(String, String)> = Vec::new();
    let mut results = String::new();
    let flush = |results: &mut String, chat: &mut Vec<ChatMessage>| {
        if !results.is_empty() {
            chat.push(ChatMessage::User(
                std::mem::take(results).trim_end().to_string(),
            ));
        }
    };
    for message in messages {
        match message.role {
            Role::Tool => {
                let id = message.tool_call_id.clone().unwrap_or_default();
                let name = names
                    .iter()
                    .find(|(call, _)| *call == id)
                    .map(|(_, name)| name.as_str())
                    .unwrap_or("tool");
                results.push_str(&format!(
                    "<tool_result name=\"{name}\">\n{}\n</tool_result>\n",
                    result_text(message)
                ));
            }
            Role::User => {
                flush(&mut results, &mut chat);
                chat.push(ChatMessage::User(message.text.clone()));
            }
            Role::Assistant => {
                flush(&mut results, &mut chat);
                let mut text = message.text.clone();
                for call in &message.tool_calls {
                    names.push((call.id.clone(), call.name.clone()));
                    let arguments: Value =
                        serde_json::from_str(&call.arguments).unwrap_or(json!({}));
                    if !text.is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&format!(
                        "{OPEN}\n{}\n{CLOSE}",
                        json!({ "name": call.name, "arguments": arguments })
                    ));
                }
                chat.push(ChatMessage::Assistant {
                    text,
                    tool_calls: Vec::new(),
                });
            }
        }
    }
    flush(&mut results, &mut chat);
    chat
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, arguments: &str) -> Parsed {
        Parsed::Call {
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// Feeds the answer in chunks of `size` bytes (on char boundaries).
    fn streamed(text: &str, size: usize) -> String {
        let mut filter = StreamFilter::default();
        let mut shown = String::new();
        let mut chunk = String::new();
        for c in text.chars() {
            chunk.push(c);
            if chunk.len() >= size {
                shown.push_str(&filter.push(&chunk));
                chunk.clear();
            }
        }
        shown.push_str(&filter.push(&chunk));
        shown.push_str(&filter.finish());
        shown
    }

    // Answers as different open models write them.
    const QWEN: &str = "I'll read the file first.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"src/main.rs\"}}\n</tool_call>";
    const TWO: &str = "<tool_call>{\"name\":\"list_dir\",\"arguments\":{\"path\":\".\"}}</tool_call>\n<tool_call>{\"name\":\"read_file\",\"arguments\":{\"path\":\"a.txt\"}}</tool_call>\nDone in a moment.";
    const FENCED: &str = "Let me check.\n<tool_call>\n```json\n{\"name\": \"shell\", \"arguments\": {\"command\": \"ls\",}}\n```\n</tool_call>";
    const OPEN_END: &str =
        "Searching.<tool_call>{\"name\": \"web_search\", \"parameters\": {\"query\": \"henia\"}}";
    const BROKEN: &str = "<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"a.txt\"</tool_call> and more";
    const STRING_ARGS: &str = "<tool_call>{\"name\": \"read_file\", \"arguments\": \"{\\\"path\\\": \\\"b\\\"}\"}</tool_call>";

    #[test]
    fn one_call_with_text_before() {
        let (text, calls) = parse(QWEN);
        assert_eq!(text, "I'll read the file first.");
        assert_eq!(calls, vec![call("read_file", r#"{"path":"src/main.rs"}"#)]);
    }

    #[test]
    fn several_calls_and_text_after() {
        let (text, calls) = parse(TWO);
        assert_eq!(text, "Done in a moment.");
        assert_eq!(
            calls,
            vec![
                call("list_dir", r#"{"path":"."}"#),
                call("read_file", r#"{"path":"a.txt"}"#)
            ]
        );
    }

    #[test]
    fn code_fence_and_trailing_comma() {
        let (text, calls) = parse(FENCED);
        assert_eq!(text, "Let me check.");
        assert_eq!(calls, vec![call("shell", r#"{"command":"ls"}"#)]);
    }

    #[test]
    fn unclosed_tag_and_parameters_key() {
        let (text, calls) = parse(OPEN_END);
        assert_eq!(text, "Searching.");
        assert_eq!(calls, vec![call("web_search", r#"{"query":"henia"}"#)]);
    }

    #[test]
    fn arguments_as_a_string() {
        let (_, calls) = parse(STRING_ARGS);
        assert_eq!(calls, vec![call("read_file", r#"{"path":"b"}"#)]);
    }

    #[test]
    fn broken_json_is_an_error_for_the_model() {
        let (text, calls) = parse(BROKEN);
        assert_eq!(text, "and more");
        let [Parsed::Invalid { error, .. }] = calls.as_slice() else {
            panic!("{calls:?}")
        };
        assert!(error.contains("not valid"), "{error}");
        let tool = to_call(calls[0].clone(), "x".into());
        assert_eq!(tool.name, INVALID);
        assert!(invalid_result(&tool.arguments).contains("<tool_call>"));
        let (_, missing) = parse("<tool_call>{\"arguments\": {}}</tool_call>");
        assert!(matches!(&missing[0], Parsed::Invalid { error, .. } if error.contains("name")));
    }

    #[test]
    fn no_tags_no_calls() {
        let (text, calls) = parse("Just an answer about <b>html</b> and a < sign.");
        assert!(calls.is_empty());
        assert_eq!(text, "Just an answer about <b>html</b> and a < sign.");
    }

    #[test]
    fn stream_never_shows_the_tags() {
        for size in [1, 2, 3, 5, 8, 64] {
            for answer in [QWEN, TWO, FENCED, OPEN_END, BROKEN] {
                let shown = streamed(answer, size);
                assert!(!shown.contains("<tool"), "size {size}: {shown:?}");
                assert!(!shown.contains("\"arguments\""), "size {size}: {shown:?}");
            }
            assert_eq!(streamed(QWEN, size), "I'll read the file first.\n");
            assert_eq!(streamed(TWO, size), "\n\nDone in a moment.");
            // Text that only starts like a tag is shown at the end.
            assert_eq!(streamed("a <tool and <b>", size), "a <tool and <b>");
        }
    }

    #[test]
    fn only_errors_about_tools_switch_to_text() {
        assert!(rejects_tools("This model does not support tools"));
        assert!(rejects_tools("\"tool_choice\" is not allowed"));
        assert!(rejects_tools(
            "Function calling is not enabled for this model"
        ));
        assert!(!rejects_tools("no such model"));
        assert!(!rejects_tools("messages: field required"));
    }

    #[test]
    fn modes_follow_model_then_provider() {
        let rule = |model: Option<&str>, mode| ToolCallModeRule {
            provider_id: "p".into(),
            model: model.map(str::to_string),
            mode,
        };
        let rules = vec![
            rule(None, ToolCallMode::Text),
            rule(Some("m"), ToolCallMode::Native),
        ];
        assert_eq!(mode_for(&rules, "p", "m"), ToolCallMode::Native);
        assert_eq!(mode_for(&rules, "p", "other"), ToolCallMode::Text);
        assert_eq!(mode_for(&rules, "q", "m"), ToolCallMode::Auto);
    }

    #[test]
    fn history_writes_calls_and_results_as_text() {
        let blank = |id: &str, role| Message {
            origin: None,
            id: id.into(),
            role,
            text: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_result: None,
            is_error: false,
            trimmed: false,
        };
        let messages = vec![
            Message {
                text: "go".into(),
                ..blank("1", Role::User)
            },
            Message {
                text: "Reading.".into(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "read_file".into(),
                    arguments: r#"{"path":"a"}"#.into(),
                }],
                ..blank("2", Role::Assistant)
            },
            Message {
                tool_call_id: Some("c1".into()),
                ..blank("3", Role::Tool)
            },
        ];
        let chat = history(&messages, |_| "content".into());
        assert_eq!(chat.len(), 3);
        let ChatMessage::Assistant { text, tool_calls } = &chat[1] else {
            panic!()
        };
        assert!(tool_calls.is_empty());
        assert!(text.starts_with("Reading.\n<tool_call>"), "{text}");
        assert_eq!(parse(text).1, vec![call("read_file", r#"{"path":"a"}"#)]);
        assert_eq!(
            chat[2],
            ChatMessage::User("<tool_result name=\"read_file\">\ncontent\n</tool_result>".into())
        );
    }
}
