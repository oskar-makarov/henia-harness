use std::time::Duration;

use henia_protocol::{ProviderKind, Usage};
use henia_provider::mock::{data, finish, usage, MockServer, Reply, DONE};
use henia_provider::{
    ChatMessage, ChatRequest, Completion, Delta, Provider, ProviderError, ToolDef,
};
use serde_json::json;

fn provider(server: &MockServer, kind: ProviderKind) -> Provider {
    let mut provider = Provider::new(kind, &server.url, Some("test-key".into()));
    provider.retry_base = Duration::from_millis(5);
    provider
}

fn request() -> ChatRequest {
    ChatRequest {
        model: "mock-model".into(),
        messages: vec![
            ChatMessage::System("sys".into()),
            ChatMessage::User("hi".into()),
        ],
        tools: vec![ToolDef {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({ "type": "object", "properties": { "path": { "type": "string" } } }),
        }],
        info: None,
    }
}

async fn run(
    server: &MockServer,
    kind: ProviderKind,
) -> (Result<Completion, ProviderError>, Vec<String>) {
    let provider = provider(server, kind);
    let body = provider.chat_body(&request());
    let mut deltas = Vec::new();
    let result = provider
        .stream_chat(&body, &mut |delta| {
            deltas.push(match delta {
                Delta::Text(t) => format!("text:{t}"),
                Delta::Reasoning(t) => format!("reasoning:{t}"),
            })
        })
        .await;
    (result, deltas)
}

#[tokio::test]
async fn plain_text_with_reasoning_and_usage() {
    let server = MockServer::start(vec![Reply::sse(vec![
        ": keepalive".into(),
        data(json!({ "role": "assistant", "content": "" })),
        data(json!({ "reasoning_content": "thinking" })),
        data(json!({ "content": "Hel" })),
        data(json!({})),
        data(json!({ "content": "lo" })),
        finish("stop"),
        format!(
            "data: {}",
            json!({ "choices": [], "usage": {
                "prompt_tokens": 12, "completion_tokens": 7,
                "completion_tokens_details": { "reasoning_tokens": 3 }
            } })
        ),
        DONE.into(),
    ])])
    .await;
    let (result, deltas) = run(&server, ProviderKind::Venice).await;
    let completion = result.unwrap();
    assert_eq!(completion.text, "Hello");
    assert_eq!(completion.reasoning, "thinking");
    assert_eq!(deltas, ["reasoning:thinking", "text:Hel", "text:lo"]);
    assert_eq!(
        completion.usage,
        Some(Usage {
            prompt_tokens: 12,
            completion_tokens: 7,
            reasoning_tokens: 3
        })
    );

    let sent = &server.requests()[0];
    assert_eq!(sent.authorization.as_deref(), Some("Bearer test-key"));
    assert_eq!(sent.body["stream"], true);
    assert_eq!(sent.body["stream_options"]["include_usage"], true);
    assert_eq!(sent.body["tools"][0]["function"]["name"], "read_file");
    assert_eq!(
        sent.body["venice_parameters"]["include_venice_system_prompt"],
        false
    );
}

#[tokio::test]
async fn plain_servers_get_no_venice_parameters() {
    let server = MockServer::start(vec![Reply::text("ok")]).await;
    let (result, _) = run(&server, ProviderKind::OpenaiCompatible).await;
    assert_eq!(result.unwrap().text, "ok");
    assert!(server.requests()[0].body.get("venice_parameters").is_none());
}

#[tokio::test]
async fn tool_call_split_across_chunks() {
    let call = |function: serde_json::Value| {
        data(json!({ "tool_calls": [{ "index": 0, "function": function }] }))
    };
    let server = MockServer::start(vec![Reply::sse(vec![
        data(json!({ "tool_calls": [{
            "index": 0, "id": "call_1", "type": "function",
            "function": { "name": "read_file", "arguments": "" }
        }] })),
        call(json!({ "arguments": "{\"pa" })),
        call(json!({ "arguments": "th\": \"a" })),
        call(json!({ "arguments": ".txt\"}" })),
        finish("tool_calls"),
        DONE.into(),
    ])])
    .await;
    let completion = run(&server, ProviderKind::Venice).await.0.unwrap();
    assert_eq!(completion.tool_calls.len(), 1);
    assert_eq!(completion.tool_calls[0].id, "call_1");
    assert_eq!(completion.tool_calls[0].name, "read_file");
    assert_eq!(completion.tool_calls[0].arguments, r#"{"path": "a.txt"}"#);
}

#[tokio::test]
async fn parallel_tool_calls_interleaved() {
    let part = |index: u32, id: Option<&str>, name: Option<&str>, arguments: &str| {
        data(json!({ "tool_calls": [{
            "index": index, "id": id,
            "function": { "name": name, "arguments": arguments }
        }] }))
    };
    let server = MockServer::start(vec![Reply::sse(vec![
        part(0, Some("a"), Some("read_file"), "{\"path\":"),
        part(1, Some("b"), Some("list_dir"), "{\"path\":"),
        part(0, None, None, "\"one\"}"),
        part(1, None, None, "\".\"}"),
        finish("tool_calls"),
        DONE.into(),
    ])])
    .await;
    let calls = run(&server, ProviderKind::Venice)
        .await
        .0
        .unwrap()
        .tool_calls;
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (calls[0].id.as_str(), calls[0].arguments.as_str()),
        ("a", r#"{"path":"one"}"#)
    );
    assert_eq!(
        (calls[1].id.as_str(), calls[1].arguments.as_str()),
        ("b", r#"{"path":"."}"#)
    );
}

#[tokio::test]
async fn invalid_arguments_are_passed_through() {
    let server = MockServer::start(vec![Reply::tool_calls(&[(
        "c",
        "read_file",
        "{\"path\": ",
    )])])
    .await;
    let calls = run(&server, ProviderKind::Venice)
        .await
        .0
        .unwrap()
        .tool_calls;
    assert_eq!(calls[0].arguments, "{\"path\": ");
}

#[tokio::test]
async fn rate_limit_is_retried() {
    let server = MockServer::start(vec![
        Reply::Status(429, r#"{"error":"slow down"}"#.into()),
        Reply::Status(503, r#"{"error":"busy"}"#.into()),
        Reply::text("fine"),
    ])
    .await;
    let completion = run(&server, ProviderKind::Venice).await.0.unwrap();
    assert_eq!(completion.text, "fine");
    assert_eq!(server.requests().len(), 3);
}

#[tokio::test]
async fn rate_limit_gives_up_after_retries() {
    let replies = (0..4).map(|_| Reply::Status(429, r#"{"error":"slow down"}"#.into()));
    let server = MockServer::start(replies.collect()).await;
    let error = run(&server, ProviderKind::Venice).await.0.unwrap_err();
    assert_eq!(
        error,
        ProviderError::RateLimited {
            message: "slow down".into(),
            reset_at: None
        }
    );
    assert_eq!(server.requests().len(), 4);
}

#[tokio::test]
async fn auth_balance_and_bad_request_are_not_retried() {
    for (code, expected) in [
        (401, ProviderError::Auth),
        (402, ProviderError::NoBalance),
        (400, ProviderError::BadRequest("bad model".into())),
    ] {
        let server = MockServer::start(vec![
            Reply::Status(code, r#"{"error":"bad model"}"#.into()),
            Reply::text("never"),
        ])
        .await;
        let error = run(&server, ProviderKind::Venice).await.0.unwrap_err();
        assert_eq!(error, expected);
        assert_eq!(server.requests().len(), 1);
        assert!(!error.to_string().is_empty());
    }
}

#[tokio::test]
async fn cut_stream_is_an_error() {
    let server = MockServer::start(vec![Reply::Sse {
        lines: vec![
            data(json!({ "content": "par" })),
            data(json!({ "content": "tial" })),
        ],
        delay: Duration::from_millis(5),
        cut: true,
    }])
    .await;
    let (result, deltas) = run(&server, ProviderKind::Venice).await;
    assert_eq!(result.unwrap_err(), ProviderError::StreamInterrupted);
    assert_eq!(deltas, ["text:par", "text:tial"]);
}

#[tokio::test]
async fn stream_ending_without_finish_is_an_error() {
    let server =
        MockServer::start(vec![Reply::sse(vec![data(json!({ "content": "half" }))])]).await;
    assert_eq!(
        run(&server, ProviderKind::Venice).await.0.unwrap_err(),
        ProviderError::StreamInterrupted
    );
}

#[tokio::test]
async fn missing_done_marker_is_tolerated() {
    let server = MockServer::start(vec![Reply::sse(vec![
        data(json!({ "content": "all" })),
        finish("stop"),
        usage(5, 1),
    ])])
    .await;
    let completion = run(&server, ProviderKind::Venice).await.0.unwrap();
    assert_eq!(completion.text, "all");
    assert_eq!(completion.usage.unwrap().prompt_tokens, 5);
}

#[tokio::test]
async fn error_inside_stream() {
    let server = MockServer::start(vec![Reply::sse(vec![
        data(json!({ "content": "a" })),
        r#"data: {"error":{"message":"model overloaded"}}"#.into(),
    ])])
    .await;
    assert_eq!(
        run(&server, ProviderKind::Venice).await.0.unwrap_err(),
        ProviderError::Api("model overloaded".into())
    );
}

#[tokio::test]
async fn lists_models() {
    let server = MockServer::start(vec![]).await;
    let models = provider(&server, ProviderKind::Venice)
        .list_models()
        .await
        .unwrap();
    assert_eq!(models[0].id, "mock-model");
    assert_eq!(models[0].context_length, Some(100000));
}

#[tokio::test]
async fn cost_cache_and_limits_are_read() {
    let server = MockServer::start(vec![Reply::sse(vec![
        data(json!({ "content": "ok" })),
        finish("stop"),
        format!(
            "data: {}",
            json!({ "choices": [], "cost": { "usd": 0.0042, "diem": 0.0042 }, "usage": {
                "prompt_tokens": 100, "completion_tokens": 5,
                "prompt_tokens_details": { "cached_tokens": 60 }
            } })
        ),
        DONE.into(),
    ])])
    .await;
    server.set_headers(&[
        ("x-venice-balance-usd", "12.5"),
        ("x-venice-balance-diem", "3"),
        ("x-ratelimit-remaining-requests", "99"),
        ("x-ratelimit-reset-requests", "1794600000000"),
    ]);
    let completion = run(&server, ProviderKind::Venice).await.0.unwrap();
    assert_eq!(completion.cost_usd, Some(0.0042));
    assert_eq!(completion.cached_tokens, 60);
    let limits = completion.limits.unwrap();
    assert_eq!(
        (limits.balance_usd, limits.balance_diem),
        (Some(12.5), Some(3.0))
    );
    assert_eq!(limits.requests_remaining, Some(99));
    assert_eq!(limits.requests_reset.as_deref(), Some("1794600000000"));
    assert_eq!(limits.tokens_remaining, None);

    let plain = MockServer::start(vec![Reply::text("ok")]).await;
    let completion = run(&plain, ProviderKind::OpenaiCompatible).await.0.unwrap();
    assert_eq!((completion.cost_usd, completion.limits), (None, None));
}

#[tokio::test]
async fn long_rate_limit_is_returned_with_its_reset_time() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let reset = now + 2 * 3_600_000;
    let server = MockServer::start(vec![
        Reply::StatusWithHeaders(
            429,
            r#"{"error":"daily limit"}"#.into(),
            vec![("x-ratelimit-reset-requests".into(), reset.to_string())],
        ),
        Reply::text("never"),
    ])
    .await;
    let error = run(&server, ProviderKind::Venice).await.0.unwrap_err();
    assert_eq!(
        error,
        ProviderError::RateLimited {
            message: "daily limit".into(),
            reset_at: Some(reset)
        }
    );
    assert_eq!(server.requests().len(), 1, "a long limit is not retried");

    // Retry-After in seconds and OpenAI-style durations are read too.
    let server = MockServer::start(vec![Reply::StatusWithHeaders(
        429,
        r#"{"error":"slow"}"#.into(),
        vec![("x-ratelimit-reset-tokens".into(), "1h30m0s".into())],
    )])
    .await;
    let Err(ProviderError::RateLimited {
        reset_at: Some(at), ..
    }) = run(&server, ProviderKind::Openai).await.0
    else {
        panic!("expected a long limit")
    };
    assert!(
        at >= now + 5_390_000 && at <= now + 5_500_000,
        "{}",
        at - now
    );
}
