//! The native APIs of OpenAI and Anthropic against recorded streams.

use std::time::Duration;

use henia_protocol::{ModelInfo, ProviderKind, ToolCall, Usage};
use henia_provider::mock::{event, MockServer, Reply};
use henia_provider::{
    ChatMessage, ChatRequest, Completion, Delta, Protocol, Provider, ProviderError, ToolDef,
};
use serde_json::{json, Value};

const KEY: &str = "not-a-real-key";
const CLAUDE: &str = "claude-opus-5-6";
const GPT: &str = "gpt-5.6";

fn provider(server: &MockServer) -> Provider {
    let mut provider = Provider::new(ProviderKind::Openai, &server.url, Some(KEY.into()));
    provider.retry_base = Duration::from_millis(1);
    provider
}

fn request(model: &str, messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        model: model.into(),
        messages,
        tools: vec![ToolDef {
            name: "read_file".into(),
            description: "Reads a file".into(),
            parameters: json!({ "anyOf": [{ "required": ["path"] }], "properties": { "path": { "type": "string" } } }),
        }],
        info: None,
    }
}

fn start() -> Vec<ChatMessage> {
    vec![
        ChatMessage::System("Be brief.".into()),
        ChatMessage::User("Read a.txt".into()),
    ]
}

/// The conversation after the first answer and the result of its call.
fn next(answer: &Completion, call_id: &str) -> Vec<ChatMessage> {
    let mut messages = start();
    messages.push(ChatMessage::Assistant {
        text: answer.text.clone(),
        tool_calls: answer.tool_calls.clone(),
        native: answer.native.clone(),
    });
    messages.push(ChatMessage::Tool {
        call_id: call_id.into(),
        text: "hello".into(),
    });
    messages
}

async fn send(
    server: &MockServer,
    request: &ChatRequest,
) -> (Result<Completion, ProviderError>, String) {
    let provider = provider(server);
    let body = provider.chat_body(request);
    let mut seen = String::new();
    let result = provider
        .stream_chat(&body, &mut |delta| match delta {
            Delta::Text(text) => seen.push_str(text),
            Delta::Reasoning(text) => seen.push_str(&format!("<{text}>")),
        })
        .await;
    (result, seen)
}

fn block(index: u32, start: Value, deltas: &[Value]) -> Vec<String> {
    let mut lines = vec![event(
        json!({ "type": "content_block_start", "index": index, "content_block": start }),
    )];
    lines.extend(deltas.iter().map(|delta| {
        event(json!({ "type": "content_block_delta", "index": index, "delta": delta }))
    }));
    lines.push(event(
        json!({ "type": "content_block_stop", "index": index }),
    ));
    lines
}

fn claude(blocks: Vec<Vec<String>>, stop: Value) -> Reply {
    let mut lines = vec![
        event(
            json!({ "type": "message_start", "message": { "id": "msg_1", "role": "assistant", "content": [],
            "usage": { "input_tokens": 20, "cache_creation_input_tokens": 300, "cache_read_input_tokens": 1000, "output_tokens": 1 } } }),
        ),
        event(json!({ "type": "ping" })),
    ];
    lines.extend(blocks.into_iter().flatten());
    lines.push(event(json!({ "type": "message_delta", "delta": stop,
        "usage": { "output_tokens": 90, "output_tokens_details": { "thinking_tokens": 40 } } })));
    lines.push(event(json!({ "type": "message_stop" })));
    Reply::sse(lines)
}

fn claude_call() -> Reply {
    claude(
        vec![
            block(
                0,
                json!({ "type": "thinking", "thinking": "", "signature": "" }),
                &[
                    json!({ "type": "thinking_delta", "thinking": "I need " }),
                    json!({ "type": "thinking_delta", "thinking": "the file." }),
                    json!({ "type": "signature_delta", "signature": "c2lnbmVk" }),
                ],
            ),
            block(
                1,
                json!({ "type": "redacted_thinking", "data": "b3BhcXVl" }),
                &[],
            ),
            block(
                2,
                json!({ "type": "text", "text": "" }),
                &[json!({ "type": "text_delta", "text": "Reading." })],
            ),
            block(
                3,
                json!({ "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {} }),
                &[
                    json!({ "type": "input_json_delta", "partial_json": "" }),
                    json!({ "type": "input_json_delta", "partial_json": "{\"path\":" }),
                    json!({ "type": "input_json_delta", "partial_json": " \"a.txt\"}" }),
                ],
            ),
        ],
        json!({ "stop_reason": "tool_use", "stop_sequence": null }),
    )
}

fn claude_text(text: &str) -> Reply {
    claude(
        vec![block(
            0,
            json!({ "type": "text", "text": "" }),
            &[json!({ "type": "text_delta", "text": text })],
        )],
        json!({ "stop_reason": "end_turn" }),
    )
}

#[tokio::test]
async fn messages_stream_tools_thinking_and_usage() {
    let server = MockServer::start_native(Protocol::Messages, vec![claude_call()]).await;
    let (result, seen) = send(&server, &request(CLAUDE, start())).await;
    let answer = result.unwrap();
    assert_eq!(seen, "<I need ><the file.>Reading.");
    assert_eq!(answer.reasoning, "I need the file.");
    assert_eq!(
        answer.tool_calls,
        [ToolCall {
            id: "toolu_1".into(),
            name: "read_file".into(),
            arguments: "{\"path\": \"a.txt\"}".into()
        }]
    );
    // The whole prompt, with what the cache read and wrote; thinking inside the output.
    assert_eq!(
        answer.usage,
        Some(Usage {
            prompt_tokens: 1320,
            completion_tokens: 90,
            reasoning_tokens: 40
        })
    );
    assert_eq!(
        (answer.cached_tokens, answer.cache_write_tokens),
        (1000, 300)
    );

    let sent = &server.requests()[0];
    assert_eq!(sent.path, "/messages");
    assert_eq!(sent.api_key.as_deref(), Some(KEY));
    assert_eq!(sent.api_version.as_deref(), Some("2023-06-01"));
    assert_eq!(sent.authorization, None);
    let body = &sent.body;
    assert_eq!(body["max_tokens"], 64_000);
    assert_eq!(
        body["thinking"],
        json!({ "type": "adaptive", "display": "summarized" })
    );
    assert_eq!(body["system"][0]["text"], "Be brief.");
    assert_eq!(body["system"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(body["tools"][0]["input_schema"]["type"], "object");
    assert!(body["tools"][0]["input_schema"].get("anyOf").is_none());
}

#[tokio::test]
async fn signed_thinking_goes_back_unchanged_until_something_before_it_changes() {
    let server = MockServer::start_native(
        Protocol::Messages,
        vec![claude_call(), claude_text("It says hello.")],
    )
    .await;
    // The first request ended with a status note, which the caller repeats before the answer.
    let mut first = start();
    first.push(ChatMessage::Note("Budget: $1 spent".into()));
    let answer = send(&server, &request(CLAUDE, first)).await.0.unwrap();
    let again = |answer: &Completion| {
        let mut messages = next(answer, "toolu_1");
        messages.insert(2, ChatMessage::Note("Budget: $1 spent".into()));
        messages.push(ChatMessage::Note("Budget: $2 spent".into()));
        messages
    };
    let second = request(CLAUDE, again(&answer));
    send(&server, &second).await.0.unwrap();

    let sent = server.requests();
    let (one, two) = (&sent[0].body, &sent[1].body);
    let plain = |value: &Value| {
        let mut value = value.clone();
        for block in value["content"].as_array_mut().unwrap() {
            block.as_object_mut().unwrap().remove("cache_control");
        }
        value
    };
    assert_eq!(
        plain(&one["messages"][0]),
        plain(&two["messages"][0]),
        "append only"
    );
    assert_eq!(
        two["messages"][1]["content"],
        json!([
            { "type": "thinking", "thinking": "I need the file.", "signature": "c2lnbmVk" },
            { "type": "redacted_thinking", "data": "b3BhcXVl" },
            { "type": "text", "text": "Reading." },
            { "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": { "path": "a.txt" } }
        ])
    );
    let last = &two["messages"][2];
    assert_eq!(last["role"], "user");
    assert_eq!(last["content"][0]["type"], "tool_result");
    assert_eq!(last["content"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(last["content"][1]["text"], "Budget: $2 spent");
    assert!(last["content"][1].get("cache_control").is_none());
    let marks = two.to_string().matches("cache_control").count();
    assert_eq!(
        marks, 3,
        "system, the message before, the last stable block"
    );

    // Anything changed before the answer, or another model: only text and calls are left.
    let provider = provider(&server);
    let kinds = |request: &ChatRequest| -> Vec<String> {
        let body = provider.chat_body(request);
        let blocks = body["messages"][1]["content"].as_array().unwrap();
        blocks
            .iter()
            .map(|b| b["type"].as_str().unwrap().to_string())
            .collect()
    };
    assert_eq!(kinds(&second).len(), 4);
    let mut changes: Vec<ChatRequest> = vec![second.clone(); 4];
    changes[0].messages[0] = ChatMessage::System("Be long.".into());
    changes[1].messages[1] = ChatMessage::User("Read b.txt".into());
    changes[2].tools[0].description = "Reads".into();
    changes[3].model = "claude-sonnet-5-6".into();
    for changed in &changes {
        assert_eq!(kinds(changed), ["text", "tool_use"]);
    }
    // The order of the tools is not a change.
    let tool = ToolDef {
        name: "a".into(),
        description: String::new(),
        parameters: json!({}),
    };
    let mut two_tools = request(CLAUDE, start());
    two_tools.tools.push(tool);
    server.push(claude_call());
    let answer = send(&server, &two_tools).await.0.unwrap();
    two_tools.messages = next(&answer, "toolu_1");
    two_tools.tools.reverse();
    assert_eq!(kinds(&two_tools).len(), 4);
}

#[tokio::test]
async fn messages_pictures_and_answers_of_another_provider() {
    let server = MockServer::start_native(Protocol::Messages, vec![]).await;
    let mut messages = start();
    messages.push(ChatMessage::Assistant {
        text: String::new(),
        tool_calls: vec![ToolCall {
            id: "functions.read:0".into(),
            name: "read_file".into(),
            arguments: "broken".into(),
        }],
        native: None,
    });
    messages.push(ChatMessage::Tool {
        call_id: "functions.read:0".into(),
        text: "Error".into(),
    });
    messages.push(ChatMessage::UserImages {
        text: "The picture:".into(),
        images: vec!["data:image/png;base64,iVBORw0".into()],
    });
    let body = provider(&server).chat_body(&request(CLAUDE, messages));
    let call = &body["messages"][1]["content"][0];
    let answer = body["messages"][2]["content"].as_array().unwrap();
    assert_eq!(call["input"], json!({}));
    assert_eq!(call["id"], answer[0]["tool_use_id"]);
    assert!(!call["id"].as_str().unwrap().contains(['.', ':']));
    assert_eq!(
        answer[2]["source"],
        json!({ "type": "base64", "media_type": "image/png", "data": "iVBORw0" })
    );
}

#[tokio::test]
async fn messages_errors_and_ends() {
    let overloaded = || {
        event(
            json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } }),
        )
    };
    let status = |kind: &str, message: &str| {
        json!({ "type": "error", "error": { "type": kind, "message": message } }).to_string()
    };
    // An overload by status and one inside a silent stream are tried again.
    let server = MockServer::start_native(
        Protocol::Messages,
        vec![
            Reply::Status(529, status("overloaded_error", "Overloaded")),
            Reply::sse(vec![overloaded()]),
            claude_text("ok"),
        ],
    )
    .await;
    assert_eq!(
        send(&server, &request(CLAUDE, start()))
            .await
            .0
            .unwrap()
            .text,
        "ok"
    );
    assert_eq!(server.requests().len(), 3);

    // After the first words it is not: they would be written twice.
    let mut lines = block(
        0,
        json!({ "type": "text", "text": "" }),
        &[json!({ "type": "text_delta", "text": "half" })],
    );
    lines.push(overloaded());
    server.push(Reply::sse(lines.clone()));
    assert!(matches!(
        send(&server, &request(CLAUDE, start())).await.0,
        Err(ProviderError::Http { status: 529, .. })
    ));
    lines.pop();
    server.push(Reply::sse(lines));
    assert_eq!(
        send(&server, &request(CLAUDE, start())).await.0,
        Err(ProviderError::StreamInterrupted)
    );

    server.push(Reply::Status(
        400,
        status(
            "invalid_request_error",
            "Your credit balance is too low to access the API.",
        ),
    ));
    assert_eq!(
        send(&server, &request(CLAUDE, start())).await.0,
        Err(ProviderError::NoBalance)
    );
    server.push(claude(
        vec![],
        json!({ "stop_reason": "refusal", "stop_details": { "type": "refusal", "category": "cyber", "explanation": null } }),
    ));
    let error = send(&server, &request(CLAUDE, start()))
        .await
        .0
        .unwrap_err();
    assert!(
        error.to_string().contains("declined to answer (cyber)"),
        "{error}"
    );

    // A call that was cut off before its arguments is not a call without arguments.
    server.push(claude(
        vec![block(
            0,
            json!({ "type": "tool_use", "id": "toolu_1", "name": "read_file", "input": {} }),
            &[],
        )],
        json!({ "stop_reason": "max_tokens" }),
    ));
    let cut = send(&server, &request(CLAUDE, start())).await.0.unwrap();
    assert!(serde_json::from_str::<Value>(&cut.tool_calls[0].arguments).is_err());

    // A long limit is left to the caller, with the headers read.
    server.push(Reply::StatusWithHeaders(
        429,
        status("rate_limit_error", "Slow down"),
        vec![("retry-after".into(), "120".into())],
    ));
    assert!(matches!(
        send(&server, &request(CLAUDE, start())).await.0,
        Err(ProviderError::RateLimited {
            reset_at: Some(_),
            ..
        })
    ));
    server.set_headers(&[
        ("anthropic-ratelimit-requests-limit", "50"),
        ("anthropic-ratelimit-tokens-remaining", "7000"),
    ]);
    server.push(claude_text("ok"));
    let answer = send(&server, &request(CLAUDE, start())).await.0.unwrap();
    let limits = answer.limits.unwrap();
    assert_eq!(
        (limits.requests_limit, limits.tokens_remaining),
        (Some(50), Some(7000))
    );
}

#[tokio::test]
async fn a_model_that_refuses_visible_reasoning_goes_on_without_it() {
    let refused = json!({ "error": { "message": "Your organization must be verified to generate reasoning summaries.", "type": "invalid_request_error", "param": "reasoning.summary" } });
    let server = MockServer::start_native(
        Protocol::Responses,
        vec![
            Reply::Status(400, refused.to_string()),
            gpt_text("one"),
            gpt_text("two"),
        ],
    )
    .await;
    for text in ["one", "two"] {
        let answer = send(&server, &request(GPT, start())).await.0.unwrap();
        assert_eq!(answer.text, text);
    }
    let asked: Vec<bool> = server
        .requests()
        .iter()
        .map(|r| r.body.get("reasoning").is_some())
        .collect();
    assert_eq!(asked, [true, false, false], "refused once, then remembered");
}

fn gpt(items: Vec<Value>, deltas: Vec<Value>, end: Value) -> Reply {
    let mut lines = vec![event(json!({ "type": "response.created", "response": {} }))];
    lines.extend(deltas.into_iter().map(event));
    lines.extend(items.into_iter().enumerate().map(|(index, item)| {
        event(json!({ "type": "response.output_item.done", "output_index": index, "item": item }))
    }));
    lines.push(event(end));
    Reply::sse(lines)
}

fn completed() -> Value {
    json!({ "type": "response.completed", "response": { "status": "completed", "usage": {
        "input_tokens": 2000, "input_tokens_details": { "cached_tokens": 1500, "cache_write_tokens": 100 },
        "output_tokens": 80, "output_tokens_details": { "reasoning_tokens": 50 }, "total_tokens": 2080 } } })
}

fn gpt_text(text: &str) -> Reply {
    let item = json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{ "type": "output_text", "text": text, "annotations": [] }] });
    gpt(
        vec![item],
        vec![json!({ "type": "response.output_text.delta", "output_index": 0, "delta": text })],
        completed(),
    )
}

fn gpt_items() -> Vec<Value> {
    vec![
        json!({ "type": "reasoning", "id": "rs_1", "summary": [{ "type": "summary_text", "text": "Read it." }], "encrypted_content": "b3BhcXVl" }),
        json!({ "type": "message", "id": "msg_1", "role": "assistant", "status": "completed", "phase": "commentary",
            "content": [{ "type": "output_text", "text": "Reading.", "annotations": [] }] }),
        json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"a.txt\"}", "status": "completed" }),
    ]
}

#[tokio::test]
async fn responses_stream_tools_reasoning_and_usage() {
    let deltas = vec![
        json!({ "type": "response.reasoning_summary_part.added", "output_index": 0, "summary_index": 0 }),
        json!({ "type": "response.reasoning_summary_text.delta", "output_index": 0, "delta": "Read it." }),
        json!({ "type": "response.output_item.added", "output_index": 1, "item": { "type": "message" } }),
        json!({ "type": "response.output_text.delta", "output_index": 1, "delta": "Reading." }),
        json!({ "type": "response.function_call_arguments.delta", "output_index": 2, "delta": "{" }),
    ];
    let server = MockServer::start_native(
        Protocol::Responses,
        vec![gpt(gpt_items(), deltas, completed()), gpt_text("hello")],
    )
    .await;
    let (result, seen) = send(&server, &request(GPT, start())).await;
    let answer = result.unwrap();
    assert_eq!(seen, "<Read it.>Reading.");
    assert_eq!(answer.tool_calls[0].id, "call_1");
    assert_eq!(answer.tool_calls[0].arguments, "{\"path\":\"a.txt\"}");
    assert_eq!(
        answer.usage,
        Some(Usage {
            prompt_tokens: 2000,
            completion_tokens: 80,
            reasoning_tokens: 50
        })
    );
    assert_eq!(
        (answer.cached_tokens, answer.cache_write_tokens),
        (1500, 100)
    );

    let mut messages = next(&answer, "call_1");
    messages.push(ChatMessage::UserImages {
        text: "The picture:".into(),
        images: vec!["data:image/png;base64,iVBORw0".into()],
    });
    let second = request(GPT, messages);
    send(&server, &second).await.0.unwrap();
    let sent = server.requests();
    let (one, two) = (&sent[0].body, &sent[1].body);
    assert_eq!(sent[0].path, "/responses");
    assert_eq!(
        sent[0].authorization.as_deref(),
        Some(format!("Bearer {KEY}").as_str())
    );
    assert_eq!(one["store"], false);
    assert_eq!(one["reasoning"]["summary"], "auto");
    assert_eq!(one["input"][0]["role"], "developer");
    assert_eq!(one["tools"][0]["strict"], false);
    assert_eq!(one["tools"][0]["name"], "read_file");
    assert_eq!(one["prompt_cache_key"], two["prompt_cache_key"]);
    let input = two["input"].as_array().unwrap();
    assert_eq!(input[2..5], gpt_items()[..], "every item as it came");
    assert_eq!(
        input[5],
        json!({ "type": "function_call_output", "call_id": "call_1", "output": "hello" })
    );
    assert_eq!(input[6]["content"][1]["type"], "input_image");

    // Another model cannot read the reasoning.
    let other = provider(&server).chat_body(&ChatRequest {
        model: "gpt-5.5".into(),
        ..second
    });
    assert!(!other.to_string().contains("encrypted_content"));
    assert_eq!(other["input"][2]["content"], "Reading.");
    assert_eq!(other["input"][3]["call_id"], "call_1");
}

#[tokio::test]
async fn responses_errors_and_ends() {
    let failed = |code: &str| {
        event(
            json!({ "type": "response.failed", "response": { "error": { "code": code, "message": "no" } } }),
        )
    };
    let server = MockServer::start_native(
        Protocol::Responses,
        vec![Reply::sse(vec![failed("server_error")]), gpt_text("ok")],
    )
    .await;
    assert_eq!(
        send(&server, &request(GPT, start())).await.0.unwrap().text,
        "ok"
    );
    server.push(Reply::sse(vec![failed("rate_limit_exceeded")]));
    assert!(matches!(
        send(&server, &request(GPT, start())).await.0,
        Err(ProviderError::RateLimited { .. })
    ));
    server.push(Reply::Status(
        429,
        json!({ "error": { "message": "You exceeded your current quota", "code": "insufficient_quota" } })
            .to_string(),
    ));
    assert_eq!(
        send(&server, &request(GPT, start())).await.0,
        Err(ProviderError::NoBalance)
    );
    server.push(Reply::sse(vec![event(
        json!({ "type": "response.output_text.delta", "delta": "half" }),
    )]));
    assert_eq!(
        send(&server, &request(GPT, start())).await.0,
        Err(ProviderError::StreamInterrupted)
    );
    // Cut at the limit: the text stays, the reasoning is not kept without its item.
    let cut = json!({ "type": "response.incomplete", "response": { "incomplete_details": { "reason": "max_output_tokens" }, "usage": null } });
    server.push(gpt(gpt_items()[..1].to_vec(), vec![], cut));
    let answer = send(&server, &request(GPT, start())).await.0.unwrap();
    assert_eq!(answer.native, None);
}

#[tokio::test]
async fn the_address_decides_the_api() {
    let protocol =
        |url: &str, model: &str| Provider::new(ProviderKind::Openai, url, None).protocol(model);
    for (url, model, expected) in [
        ("https://api.openai.com/v1", GPT, Protocol::Responses),
        ("https://eu.api.openai.com/v1", GPT, Protocol::Responses),
        (
            "https://api.openai.com/v1",
            "gpt-4o-search-preview",
            Protocol::ChatCompletions,
        ),
        ("https://api.anthropic.com/v1", CLAUDE, Protocol::Messages),
        (
            "https://api.venice.ai/api/v1",
            CLAUDE,
            Protocol::ChatCompletions,
        ),
        (
            "https://openrouter.ai/api/v1",
            GPT,
            Protocol::ChatCompletions,
        ),
        ("http://localhost:11434/v1", GPT, Protocol::ChatCompletions),
        (
            "https://api.openai.com.example.org/v1",
            GPT,
            Protocol::ChatCompletions,
        ),
    ] {
        assert_eq!(protocol(url, model), expected, "{url} {model}");
    }
}

#[tokio::test]
async fn anthropic_model_list_says_what_a_model_can() {
    let server = MockServer::start_native(Protocol::Messages, vec![]).await;
    let supported = |yes: bool| json!({ "supported": yes });
    server.set_models(json!({ "data": [{ "id": CLAUDE, "display_name": "Claude", "max_input_tokens": 1000000, "max_tokens": 128000,
        "capabilities": { "image_input": supported(true), "thinking": { "types": { "adaptive": supported(true) } } } }] }));
    let models: Vec<ModelInfo> = provider(&server).list_models().await.unwrap();
    assert_eq!(models[0].supports_vision, Some(true));
    assert_eq!(models[0].supports_reasoning, Some(true));
    assert_eq!(models[0].max_completion_tokens, Some(128_000));
}
