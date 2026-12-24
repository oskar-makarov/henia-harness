//! Henia's engine over the native APIs of Anthropic and OpenAI: what goes back with the next
//! request, what is dropped, and what is counted.

use std::fs;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    BudgetPolicy, Command, Event, PermissionMode, ProviderInput, ProviderKind, ResponseData,
    RunTarget, TurnEnd,
};
use henia_provider::mock::{event, MockServer, Reply};
use henia_provider::Protocol;
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast;

const CLAUDE: &str = "claude-opus-5-6";
const KEY: &str = "not-a-real-key";

struct Bench {
    app: std::sync::Arc<App>,
    events: broadcast::Receiver<(String, Event)>,
    session: String,
    project: TempDir,
    data: TempDir,
}

fn open(data: &TempDir) -> std::sync::Arc<App> {
    App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap()
}

impl Bench {
    async fn new(kind: ProviderKind, url: &str, model: &str) -> Self {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\n").unwrap();
        let app = open(&data);
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "p".into(),
            kind,
            base_url: url.into(),
            api_key: Some(KEY.into()),
            role: Default::default(),
        };
        app.handle(Command::SaveProvider { provider })
            .await
            .unwrap();
        let create = Command::CreateSession {
            group_id: None,
            project_path: project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: model.into(),
            }),
        };
        let ResponseData::Session { session } = app.handle(create).await.unwrap() else {
            panic!("expected a session")
        };
        let session = session.info.id;
        app.handle(Command::SetPermissionMode {
            session_id: session.clone(),
            mode: PermissionMode::FullAccess,
        })
        .await
        .unwrap();
        Self {
            events: app.subscribe(),
            app,
            session,
            project,
            data,
        }
    }

    /// A budget far away: its line ends every request and is another one each time.
    async fn budget(&self) {
        let policy = BudgetPolicy {
            max_tokens: Some(10_000_000),
            ..Default::default()
        };
        self.app
            .handle(Command::SetBudgetPolicy {
                session_id: Some(self.session.clone()),
                policy: Some(policy),
            })
            .await
            .unwrap();
    }

    async fn turn(&mut self, text: &str) -> (TurnEnd, henia_protocol::Usage) {
        self.app
            .handle(Command::SendMessage {
                session_id: self.session.clone(),
                text: text.into(),
                delivery: None,
            })
            .await
            .unwrap();
        loop {
            let (_, event) = tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                .await
                .expect("timed out")
                .unwrap();
            if let Event::TurnFinished { reason, usage, .. } = event {
                return (reason, usage);
            }
        }
    }
}

fn claude(content: &[Value], stop: &str) -> Reply {
    let mut lines = vec![event(
        json!({ "type": "message_start", "message": { "usage": {
        "input_tokens": 20, "cache_creation_input_tokens": 300, "cache_read_input_tokens": 1000, "output_tokens": 1 } } }),
    )];
    for (index, block) in content.iter().enumerate() {
        lines.push(event(
            json!({ "type": "content_block_start", "index": index, "content_block": block }),
        ));
        lines.push(event(
            json!({ "type": "content_block_stop", "index": index }),
        ));
    }
    lines.push(event(
        json!({ "type": "message_delta", "delta": { "stop_reason": stop },
        "usage": { "output_tokens": 90, "output_tokens_details": { "thinking_tokens": 40 } } }),
    ));
    lines.push(event(json!({ "type": "message_stop" })));
    Reply::sse(lines)
}

fn thinking(signature: &str) -> Value {
    json!({ "type": "thinking", "thinking": "Hm.", "signature": signature })
}

fn read_call(id: &str) -> Value {
    json!({ "type": "tool_use", "id": id, "name": "read_file", "input": { "path": "notes.txt" } })
}

fn text(text: &str) -> Value {
    json!({ "type": "text", "text": text })
}

/// The messages without cache marks, which are no part of what the provider signs.
fn messages(body: &Value) -> Vec<Value> {
    let mut list = body["messages"].as_array().unwrap().clone();
    for block in list
        .iter_mut()
        .flat_map(|m| m["content"].as_array_mut().unwrap())
    {
        block.as_object_mut().unwrap().remove("cache_control");
    }
    list
}

fn signatures(body: &Value) -> Vec<String> {
    messages(body)
        .iter()
        .flat_map(|m| m["content"].as_array().unwrap().clone())
        .filter_map(|b| b["signature"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn a_tool_loop_only_adds_to_what_claude_signed() {
    let mock = MockServer::start_native(
        Protocol::Messages,
        vec![
            claude(
                &[thinking("s1"), text("Reading."), read_call("toolu_1")],
                "tool_use",
            ),
            claude(&[thinking("s2"), read_call("toolu_2")], "tool_use"),
            claude(&[text("Done.")], "end_turn"),
            claude(&[thinking("s4"), text("Yes.")], "end_turn"),
        ],
    )
    .await;
    let mut b = Bench::new(ProviderKind::Anthropic, &mock.url, CLAUDE).await;
    b.budget().await;
    let (end, usage) = b.turn("read the notes").await;
    assert_eq!(end, TurnEnd::Finished);
    b.turn("sure?").await;

    let sent: Vec<Value> = mock.requests().into_iter().map(|r| r.body).collect();
    assert_eq!(sent.len(), 4);
    let strip = |system: &Value| system[0]["text"].clone();
    for pair in sent.windows(2) {
        assert_eq!(strip(&pair[0]["system"]), strip(&pair[1]["system"]));
        assert_eq!(pair[0]["tools"], pair[1]["tools"]);
        let (before, after) = (messages(&pair[0]), messages(&pair[1]));
        assert_eq!(before[..], after[..before.len()], "append only");
    }
    assert_eq!(signatures(&sent[3]), ["s1", "s2"]);
    let last = messages(&sent[3]).pop().unwrap();
    let notes = |body: &Value| {
        body.to_string()
            .matches("not a request from the user")
            .count()
    };
    assert!(last.to_string().contains("not a request from the user"));
    assert_eq!(
        notes(&sent[3]),
        4,
        "one before every answer and the new one"
    );

    // The whole prompt is counted, and thinking only once, inside the output.
    assert_eq!(
        (
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.reasoning_tokens
        ),
        (3 * 1320, 3 * 90, 3 * 40)
    );
    let ResponseData::Budget { report } = b
        .app
        .handle(Command::GetBudget {
            session_id: b.session.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("expected a budget")
    };
    assert_eq!(report.tokens, 4 * (1320 + 90));

    // The key is not in the request shown to the user, and neither is the wrong header.
    let ResponseData::LastRequest { request } = b
        .app
        .handle(Command::GetLastRequest {
            session_id: b.session.clone(),
        })
        .await
        .unwrap()
    else {
        panic!("expected a request")
    };
    let request = request.unwrap();
    assert!(request.url.ends_with("/messages"));
    assert!(request
        .headers
        .contains(&("x-api-key".into(), "********".into())));
    assert!(!format!("{request:?}").contains(KEY));

    // After a restart the signed blocks are still there. The model can change only what
    // follows: another one gets none of them.
    let session = b.session.clone();
    drop(b.events);
    drop(b.app);
    let app = open(&b.data);
    let mut b = Bench {
        events: app.subscribe(),
        app,
        ..b
    };
    mock.push(claude(&[text("Again.")], "end_turn"));
    b.turn("and now?").await;
    let body = mock.requests().pop().unwrap().body;
    assert_eq!(signatures(&body), ["s1", "s2", "s4"], "kept over a restart");
    b.app
        .handle(Command::SetModel {
            session_id: session,
            provider_id: "p".into(),
            model: "claude-sonnet-5-6".into(),
        })
        .await
        .unwrap();
    mock.push(claude(&[text("Other.")], "end_turn"));
    b.turn("you?").await;
    let body = mock.requests().pop().unwrap().body;
    assert!(signatures(&body).is_empty(), "another model reads none");
    assert!(body.to_string().contains("Reading."), "the text stays");
}

#[tokio::test]
async fn refused_blocks_are_left_out_and_the_turn_goes_on() {
    let refused = json!({ "type": "error", "error": { "type": "invalid_request_error",
        "message": "messages.1.content.0: Invalid `signature` in `thinking` block." } });
    let mock = MockServer::start_native(
        Protocol::Messages,
        vec![
            claude(&[thinking("s1"), read_call("toolu_1")], "tool_use"),
            Reply::Status(400, refused.to_string()),
            claude(&[text("Done.")], "end_turn"),
        ],
    )
    .await;
    let mut b = Bench::new(ProviderKind::Anthropic, &mock.url, CLAUDE).await;
    assert_eq!(b.turn("read").await.0, TurnEnd::Finished);
    let sent = mock.requests();
    assert_eq!(sent.len(), 3);
    assert_eq!(signatures(&sent[1].body), ["s1"]);
    assert!(signatures(&sent[2].body).is_empty());
    // The tools are still offered the native way.
    assert!(sent[2].body["tools"].is_array());
    assert!(b.project.path().join("notes.txt").exists());
}

#[tokio::test]
async fn openai_gets_its_reasoning_items_back() {
    let items = [
        json!({ "type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "b3BhcXVl" }),
        json!({ "type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "read_file", "arguments": "{\"path\":\"notes.txt\"}", "status": "completed" }),
    ];
    let end = event(
        json!({ "type": "response.completed", "response": { "usage": { "input_tokens": 100, "output_tokens": 10 } } }),
    );
    let mut first: Vec<String> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            event(json!({ "type": "response.output_item.done", "output_index": i, "item": item }))
        })
        .collect();
    first.push(end.clone());
    let second = vec![
        event(json!({ "type": "response.output_text.delta", "output_index": 0, "delta": "Done." })),
        end,
    ];
    let mock = MockServer::start_native(
        Protocol::Responses,
        vec![Reply::sse(first), Reply::sse(second)],
    )
    .await;
    let mut b = Bench::new(ProviderKind::Openai, &mock.url, "gpt-5.6").await;
    assert_eq!(b.turn("read").await.0, TurnEnd::Finished);
    let input = mock.requests()[1].body["input"].as_array().unwrap().clone();
    let at = input.iter().position(|i| i["type"] == "reasoning").unwrap();
    assert_eq!(input[at..at + 2], items);
    assert_eq!(input[at + 2]["type"], "function_call_output");
    assert!(input[at + 2]["output"].as_str().unwrap().contains("alpha"));
}
