//! History compaction, the web tools and tool calls written as text, through the agent
//! loop against a scripted provider. No real network: pages come from local stub servers.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use axum::routing::get;
use axum::Router;
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CompactionSettings, Event, PermissionDecision, PermissionKind, PermissionMode,
    ProviderInput, ProviderKind, ResponseData, Role, SessionSnapshot, ToolCallMode, ToolResult,
    TurnEnd, WebSearchProvider, WebSettings,
};
use henia_provider::mock::{data, finish, usage, MockServer, Reply, DONE};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<Event>,
    mock: MockServer,
    session: String,
    provider: String,
    _project: TempDir,
    _data: TempDir,
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

/// A tool call reported with a large prompt, as if the context were full.
fn full_call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::sse(vec![
        data(json!({ "tool_calls": [{
            "index": 0, "id": id,
            "function": { "name": name, "arguments": arguments.to_string() }
        }] })),
        finish("tool_calls"),
        usage(900, 10),
        DONE.into(),
    ])
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

/// A text answer streamed in small pieces, as a model without function calling writes.
fn chunked(text: &str, size: usize) -> Reply {
    let chars: Vec<char> = text.chars().collect();
    let mut lines: Vec<String> = chars
        .chunks(size)
        .map(|part| data(json!({ "content": part.iter().collect::<String>() })))
        .collect();
    lines.extend([finish("stop"), usage(100, 10), DONE.to_string()]);
    Reply::sse(lines)
}

impl Harness {
    async fn new(mode: PermissionMode, replies: Vec<Reply>, models: Value) -> Self {
        let mock = MockServer::start(replies).await;
        mock.set_models(models);
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
        fs::write(project.path().join("big.txt"), "lorem ipsum ".repeat(170)).unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        let provider = ProviderInput {
            id: None,
            name: "Mock".into(),
            kind: ProviderKind::Venice,
            base_url: mock.url.clone(),
            api_key: Some("sk-test".into()),
            role: Default::default(),
        };
        let ResponseData::Provider { provider } =
            request(&app, Command::SaveProvider { provider }).await
        else {
            panic!("expected a provider")
        };
        let ResponseData::Session { session } = request(
            &app,
            Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                agent_id: None,
                project_path: project.path().to_string_lossy().into_owned(),
            },
        )
        .await
        else {
            panic!("expected a session")
        };
        let session = session.info.id;
        request(
            &app,
            Command::SetModel {
                session_id: session.clone(),
                provider_id: provider.id.clone(),
                model: "mock-model".into(),
            },
        )
        .await;
        request(
            &app,
            Command::SetPermissionMode {
                session_id: session.clone(),
                mode,
            },
        )
        .await;
        Self {
            app,
            events,
            seen: Vec::new(),
            mock,
            session,
            provider: provider.id,
            _project: project,
            _data: data,
        }
    }

    async fn send(&self, text: &str) {
        request(
            &self.app,
            Command::SendMessage {
                delivery: None,
                session_id: self.session.clone(),
                text: text.into(),
            },
        )
        .await;
    }

    async fn until(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        loop {
            let (session, event) =
                tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                    .await
                    .expect("timed out waiting for an event")
                    .expect("event channel closed");
            if session != self.session {
                continue;
            }
            self.seen.push(event.clone());
            if wanted(&event) {
                return event;
            }
        }
    }

    async fn turn_end(&mut self) -> TurnEnd {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    async fn snapshot(&self) -> SessionSnapshot {
        let command = Command::GetSession {
            session_id: self.session.clone(),
        };
        match request(&self.app, command).await {
            ResponseData::Session { session } => *session,
            other => panic!("unexpected response {other:?}"),
        }
    }

    /// Chat requests for the session's model, in order (summaries go to another model).
    fn chats(&self) -> Vec<Value> {
        self.requests_for("mock-model")
    }

    fn requests_for(&self, model: &str) -> Vec<Value> {
        self.mock
            .requests()
            .into_iter()
            .map(|r| r.body)
            .filter(|b| b["model"] == model)
            .collect()
    }

    fn results(&self) -> Vec<(String, ToolResult, bool)> {
        self.seen
            .iter()
            .filter_map(|event| match event {
                Event::ToolCallFinished {
                    call_id,
                    result,
                    is_error,
                } => Some((call_id.clone(), result.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn compactions(&self) -> Vec<henia_protocol::Compaction> {
        self.seen
            .iter()
            .filter_map(|e| match e {
                Event::HistoryCompacted { compaction } => Some(compaction.clone()),
                _ => None,
            })
            .collect()
    }

    async fn compaction_settings(&self, settings: CompactionSettings) {
        request(&self.app, Command::SetCompactionSettings { settings }).await;
    }

    async fn web(&self, settings: WebSettings) {
        request(
            &self.app,
            Command::SetWebSettings {
                settings,
                brave_key: None,
                tavily_key: None,
            },
        )
        .await;
    }

    async fn tool_mode(&self, mode: ToolCallMode) {
        request(
            &self.app,
            Command::SetToolCallMode {
                provider_id: self.provider.clone(),
                model: None,
                mode: Some(mode),
            },
        )
        .await;
    }
}

fn text(result: &ToolResult) -> &str {
    match result {
        ToolResult::Text { text } | ToolResult::File { text, .. } => text,
        other => panic!("not text: {other:?}"),
    }
}

fn content(message: &Value) -> &str {
    message["content"].as_str().unwrap_or_default()
}

/// The model reports no window: the default from the settings counts.
fn no_window() -> Value {
    json!({ "data": [{ "id": "mock-model" }, { "id": "summarizer" }] })
}

fn summarizer(h: &Harness, default_window: u32) -> CompactionSettings {
    CompactionSettings {
        enabled: true,
        threshold_percent: 80,
        default_window,
        provider_id: Some(h.provider.clone()),
        model: Some("summarizer".into()),
    }
}

#[tokio::test]
async fn compaction_summarizes_the_old_part_and_keeps_the_rest() {
    let read = json!({ "path": "big.txt" });
    let replies = vec![
        full_call("c1", "read_file", read.clone()),
        full_call("c2", "read_file", read.clone()),
        full_call("c3", "read_file", read.clone()),
        Reply::text("Done."),
        full_call("c4", "read_file", read.clone()),
        Reply::text("Done again."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.compaction_settings(summarizer(&h, 1000)).await;
    h.mock.push_for(
        "summarizer",
        Reply::text("FIRST SUMMARY: big.txt was read twice."),
    );
    h.mock.push_for(
        "summarizer",
        Reply::text("SECOND SUMMARY: read three times, then again."),
    );

    h.send("Read big.txt a few times").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let compactions = h.compactions();
    assert_eq!(
        compactions.len(),
        1,
        "once over the threshold of the default window"
    );
    let first = &compactions[0];
    assert!(first.auto);
    assert_eq!(first.compacted_messages, 4, "two calls with their results");
    assert_eq!(first.model.as_deref(), Some("summarizer"));
    assert!(first.tokens_after < first.tokens_before);

    // The fourth request: the task with the summary, then the latest step verbatim.
    let chats = h.chats();
    assert_eq!(chats.len(), 4);
    let sent = chats[3]["messages"].as_array().unwrap();
    assert_eq!(sent[0]["role"], "system");
    assert_eq!(sent[1]["role"], "user");
    assert!(content(&sent[1]).starts_with("Read big.txt a few times\n\n[Earlier conversation"));
    assert!(content(&sent[1]).contains("FIRST SUMMARY"));
    assert_eq!(sent[2]["role"], "assistant");
    assert_eq!(
        sent[2]["tool_calls"][0]["id"], "c3",
        "the call stays with its result"
    );
    assert_eq!(sent[3]["role"], "tool");
    assert_eq!(sent[3]["tool_call_id"], "c3");
    assert_eq!(sent.len(), 4);

    // The summarizer got the old part as a transcript, without tools.
    let summaries = h.requests_for("summarizer");
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].get("tools").is_none());
    let transcript = content(&summaries[0]["messages"][1]);
    assert!(transcript.contains("[calls read_file"), "{transcript}");
    assert!(!transcript.contains("SUMMARY OF THE CONVERSATION BEFORE"));

    // Nothing is deleted: the session keeps every message.
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.messages.len(), 8);
    assert!(snapshot.history.iter().any(
        |e| matches!(&e.event, Event::HistoryCompacted { compaction } if compaction.id == first.id)
    ));

    // A second compaction covers the earlier summary and what came after it.
    h.send("Once more").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let compactions = h.compactions();
    assert_eq!(compactions.len(), 2);
    assert_eq!(compactions[1].compacted_messages, 8);
    let summaries = h.requests_for("summarizer");
    let transcript = content(&summaries[1]["messages"][1]);
    assert!(transcript.contains("SUMMARY OF THE CONVERSATION BEFORE THIS PART:\nFIRST SUMMARY"));
    let last = h.chats().last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .clone();
    assert!(content(&last[1]).contains("SECOND SUMMARY"));
    assert!(!content(&last[1]).contains("FIRST SUMMARY"));
    assert_eq!(last[2]["tool_calls"][0]["id"], "c4");
    assert_eq!(h.snapshot().await.messages.len(), 12);
}

#[tokio::test]
async fn compaction_waits_for_the_threshold_and_can_be_switched_off() {
    let read = json!({ "path": "big.txt" });
    let script = || {
        vec![
            call("c1", "read_file", read.clone()),
            call("c2", "read_file", read.clone()),
            call("c3", "read_file", read.clone()),
            Reply::text("Done."),
        ]
    };
    // A large window: far below the threshold.
    let mut h = Harness::new(PermissionMode::Ask, script(), no_window()).await;
    h.compaction_settings(summarizer(&h, 100_000)).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.compactions().is_empty());
    // Over the threshold but switched off: no summary.
    let mut h = Harness::new(PermissionMode::Ask, script(), no_window()).await;
    h.compaction_settings(CompactionSettings {
        enabled: false,
        ..summarizer(&h, 1000)
    })
    .await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.compactions().is_empty());
    assert!(h.requests_for("summarizer").is_empty());
    // Bad settings are refused.
    let error = h
        .app
        .handle(Command::SetCompactionSettings {
            settings: CompactionSettings {
                threshold_percent: 100,
                ..CompactionSettings::default()
            },
        })
        .await
        .unwrap_err();
    assert!(error.contains("threshold"), "{error}");
}

#[tokio::test]
async fn compact_now_by_the_user() {
    let read = json!({ "path": "notes.txt" });
    let replies = vec![
        call("c1", "read_file", read.clone()),
        call("c2", "read_file", read.clone()),
        call("c3", "read_file", read.clone()),
        Reply::text("Done."),
        Reply::text("Still here."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.compaction_settings(summarizer(&h, 100_000)).await;
    let session_id = h.session.clone();
    let compact = || Command::CompactSession {
        session_id: session_id.clone(),
    };
    let error = h.app.handle(compact()).await.unwrap_err();
    assert!(error.contains("not enough history"), "{error}");
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    h.mock
        .push_for("summarizer", Reply::text("Manual summary."));
    assert!(matches!(
        h.app.handle(compact()).await,
        Ok(ResponseData::Ok)
    ));
    h.until(|e| matches!(e, Event::HistoryCompacted { .. }))
        .await;
    let compaction = h.compactions().pop().unwrap();
    assert!(!compaction.auto);
    // The latest step stays: the final answer. Everything between the task and it is summarized.
    assert_eq!(compaction.compacted_messages, 6);
    h.send("And now?").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let sent = h.chats().last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .clone();
    assert!(content(&sent[1]).contains("Manual summary."));
    assert_eq!(content(&sent[2]), "Done.");
    assert_eq!(content(&sent[3]), "And now?");
}

async fn page_server() -> String {
    let app = Router::new()
        .route(
            "/doc",
            get(|| async {
                (
                    [("content-type", "text/html; charset=utf-8")],
                    "<html><head><title>Doc</title></head><body><nav>Menu</nav><main><h1>Henia</h1><p>An agent harness.</p></main></body></html>",
                )
            }),
        )
        .route("/moved", get(|| async { (axum::http::StatusCode::FOUND, [("location", "/doc")]) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    url
}

#[tokio::test]
async fn web_fetch_asks_and_reads_the_main_content() {
    let site = page_server().await;
    let replies = vec![
        call("c1", "web_fetch", json!({ "url": format!("{site}/moved") })),
        call("c2", "web_fetch", json!({ "url": format!("{site}/doc") })),
        Reply::text("Read it."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.web(WebSettings {
        allow_local: true,
        ..Default::default()
    })
    .await;
    h.send("Read the doc").await;
    let request = match h
        .until(|e| matches!(e, Event::PermissionRequested { .. }))
        .await
    {
        Event::PermissionRequested { request } => request,
        _ => unreachable!(),
    };
    assert_eq!(request.kind, PermissionKind::Internet);
    assert_eq!(
        request.command.as_deref(),
        Some(format!("{site}/moved").as_str())
    );
    assert!(request.can_always);
    request_ok(
        &h.app,
        Command::ResolvePermission {
            session_id: h.session.clone(),
            request_id: request.request_id,
            decision: PermissionDecision::AllowAlways { prefix: None },
        },
    )
    .await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    assert_eq!(results.len(), 2, "the second call needs no question");
    let page = text(&results[0].1);
    assert!(!results[0].2);
    assert!(page.starts_with("# Doc\n"), "{page}");
    assert!(
        page.contains(&format!("{site}/doc")),
        "the redirect was followed"
    );
    assert!(page.contains("# Henia") && page.contains("An agent harness."));
    assert!(!page.contains("Menu"));
    assert_eq!(
        h.seen
            .iter()
            .filter(|e| matches!(e, Event::PermissionRequested { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn web_fetch_refuses_local_addresses_by_default() {
    let site = page_server().await;
    let replies = vec![
        call("c1", "web_fetch", json!({ "url": format!("{site}/doc") })),
        Reply::text("Blocked."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies, no_window()).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    assert!(results[0].2);
    assert!(
        text(&results[0].1).contains("local address"),
        "{:?}",
        results[0]
    );
    // Without a search provider there is no web_search tool.
    let tools: Vec<String> = h.chats()[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap().to_string())
        .collect();
    assert!(tools.contains(&"web_fetch".to_string()));
    assert!(!tools.contains(&"web_search".to_string()));
}

#[tokio::test]
async fn web_search_through_venice() {
    let replies = vec![
        call(
            "c1",
            "web_search",
            json!({ "query": "henia harness", "count": 3 }),
        ),
        Reply::text("Found it."),
    ];
    let mut h = Harness::new(PermissionMode::FullAccess, replies, no_window()).await;
    h.web(WebSettings {
        search_provider: Some(WebSearchProvider::Venice),
        ..Default::default()
    })
    .await;
    let ResponseData::WebSettings { web } = request(&h.app, Command::GetWebSettings).await else {
        panic!()
    };
    assert_eq!(web.venice_provider_id.as_deref(), Some(h.provider.as_str()));
    h.send("Search").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    let found = text(&results[0].1);
    assert!(!results[0].2, "{found}");
    assert!(
        found.contains("1. About henia harness\n   https://example.com/a\n   First result."),
        "{found}"
    );
    let searches = h.mock.search_requests();
    assert_eq!(
        searches,
        vec![json!({ "query": "henia harness", "limit": 3 })]
    );
    // The keys of other providers are stored as secrets, never shown.
    let ResponseData::WebSettings { web } = request(
        &h.app,
        Command::SetWebSettings {
            settings: WebSettings {
                search_provider: Some(WebSearchProvider::Brave),
                ..Default::default()
            },
            brave_key: Some("brave-secret".into()),
            tavily_key: None,
        },
    )
    .await
    else {
        panic!()
    };
    assert!(web.has_brave_key && !web.has_tavily_key);
    assert!(!serde_json::to_string(&web)
        .unwrap()
        .contains("brave-secret"));
}

#[tokio::test]
async fn text_mode_runs_calls_written_as_tags() {
    let answer = "Let me look.\n<tool_call>\n{\"name\": \"read_file\", \"arguments\": {\"path\": \"notes.txt\"}}\n</tool_call>";
    let replies = vec![chunked(answer, 3), Reply::text("It says alpha.")];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.tool_mode(ToolCallMode::Text).await;
    h.send("What is in notes?").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    // The user never saw the tags: the text streamed without them, the call as a tool block.
    let streamed: String = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(!streamed.contains("<tool"), "{streamed}");
    assert!(streamed.starts_with("Let me look."));
    assert!(h
        .seen
        .iter()
        .any(|e| matches!(e, Event::ToolCallStarted { name, .. } if name == "read_file")));
    let results = h.results();
    assert_eq!(text(&results[0].1), "alpha\nbeta\ngamma\n");
    let messages = h.snapshot().await.messages;
    assert_eq!(messages[1].text, "Let me look.");
    assert_eq!(messages[1].tool_calls[0].name, "read_file");

    // The requests carry no tools field: tools are in the system message, results in tags.
    let chats = h.chats();
    for chat in &chats {
        assert!(chat.get("tools").is_none());
        assert!(content(&chat["messages"][0]).contains("<tool_call>"));
        assert!(content(&chat["messages"][0]).contains("## read_file"));
    }
    let second = chats[1]["messages"].as_array().unwrap();
    assert_eq!(second[2]["role"], "assistant");
    assert!(content(&second[2]).contains("<tool_call>"));
    assert!(second[2].get("tool_calls").is_none());
    assert_eq!(second[3]["role"], "user");
    assert!(content(&second[3]).starts_with("<tool_result name=\"read_file\">\nalpha"));
}

#[tokio::test]
async fn broken_calls_go_back_to_the_model_to_correct() {
    let broken = "<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": </tool_call>";
    let fixed = "<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"notes.txt\"}}</tool_call><tool_call>{\"name\": \"list_dir\", \"arguments\": {\"path\": \".\"}}</tool_call>";
    let replies = vec![chunked(broken, 4), chunked(fixed, 7), Reply::text("Ok.")];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.tool_mode(ToolCallMode::Text).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    assert_eq!(results.len(), 3);
    assert!(results[0].2);
    assert!(
        text(&results[0].1).contains("could not be read"),
        "{:?}",
        results[0]
    );
    assert!(
        !results[1].2 && !results[2].2,
        "both calls of one answer ran"
    );
    let second = h.chats()[1]["messages"].as_array().unwrap().clone();
    assert!(content(second.last().unwrap()).contains("could not be read"));
}

#[tokio::test]
async fn auto_mode_falls_back_to_text_when_tools_are_rejected() {
    let answer = "<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"notes.txt\"}}</tool_call>";
    let replies = vec![
        Reply::Status(
            400,
            r#"{"error":"tools are not supported by this model"}"#.into(),
        ),
        chunked(answer, 5),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let chats = h.chats();
    assert_eq!(chats.len(), 3);
    assert!(chats[0].get("tools").is_some());
    assert!(
        chats[1].get("tools").is_none(),
        "the same step again, as text"
    );
    assert!(
        chats[2].get("tools").is_none(),
        "the session stays in text mode"
    );
    assert_eq!(text(&h.results()[0].1), "alpha\nbeta\ngamma\n");
}

#[tokio::test]
async fn auto_mode_reads_a_call_written_as_text_and_native_mode_does_not() {
    let answer = "Sure.<tool_call>{\"name\": \"read_file\", \"arguments\": {\"path\": \"notes.txt\"}}</tool_call>";
    let mut h = Harness::new(
        PermissionMode::Ask,
        vec![chunked(answer, 6), Reply::text("Done.")],
        no_window(),
    )
    .await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(h.results().len(), 1);
    assert!(h.chats()[1].get("tools").is_none(), "switched to text mode");

    let mut h = Harness::new(PermissionMode::Ask, vec![chunked(answer, 6)], no_window()).await;
    h.tool_mode(ToolCallMode::Native).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.results().is_empty());
    let messages = h.snapshot().await.messages;
    assert_eq!(messages[1].role, Role::Assistant);
    assert!(
        messages[1].text.contains("<tool_call>"),
        "native mode keeps the text as it is"
    );
}

#[tokio::test]
async fn a_model_without_function_calling_starts_in_text_mode() {
    let models = json!({ "data": [{ "id": "mock-model", "model_spec": {
        "capabilities": { "supportsFunctionCalling": false }
    } }] });
    let mut h = Harness::new(PermissionMode::Ask, vec![Reply::text("Hi.")], models).await;
    h.send("Hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let chat = &h.chats()[0];
    assert!(chat.get("tools").is_none());
    assert!(content(&chat["messages"][0]).contains("# Tools"));
}

async fn request_ok(app: &App, command: Command) {
    assert!(matches!(request(app, command).await, ResponseData::Ok));
}

#[tokio::test]
async fn auto_mode_keeps_prose_that_only_mentions_the_tags() {
    // A native model explaining the format: the tag is never closed, and what it shows is
    // not a call of an offered tool.
    let prose = "Open models write calls as <tool_call>{\"name\": \"x\"} and Henia reads them.";
    let mut h = Harness::new(
        PermissionMode::Ask,
        vec![chunked(prose, 5), Reply::text("More.")],
        no_window(),
    )
    .await;
    h.send("How do text calls work?").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.results().is_empty(), "nothing ran");
    let streamed: String = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(streamed, prose, "the user saw all of it");
    assert_eq!(h.snapshot().await.messages[1].text, prose);
    h.send("And?").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.chats()[1].get("tools").is_some(), "still native");
}

#[tokio::test]
async fn a_message_sent_during_a_manual_compaction_runs_after_it() {
    let read = json!({ "path": "notes.txt" });
    let replies = vec![
        call("c1", "read_file", read.clone()),
        call("c2", "read_file", read.clone()),
        call("c3", "read_file", read.clone()),
        Reply::text("Done."),
        Reply::text("Answer after the summary."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies, no_window()).await;
    h.compaction_settings(summarizer(&h, 100_000)).await;
    h.send("Read").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    // A summary that takes a while to write.
    let mut slow = Vec::new();
    for word in ["Slow ", "summary."] {
        slow.push(data(json!({ "content": word })));
    }
    slow.extend([finish("stop"), usage(10, 5), DONE.to_string()]);
    h.mock.push_for(
        "summarizer",
        Reply::Sse {
            lines: slow,
            delay: Duration::from_millis(150),
            cut: false,
        },
    );
    let app = h.app.clone();
    let session_id = h.session.clone();
    let compacting =
        tokio::spawn(async move { app.handle(Command::CompactSession { session_id }).await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let queued = request(
        &h.app,
        Command::SendMessage {
            delivery: None,
            session_id: h.session.clone(),
            text: "Meanwhile".into(),
        },
    )
    .await;
    assert!(
        matches!(queued, ResponseData::MessageAccepted { queue_id: Some(_) }),
        "the message waits for the summary"
    );
    assert!(compacting.await.unwrap().is_ok());
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let sent = h.chats().last().unwrap()["messages"]
        .as_array()
        .unwrap()
        .clone();
    assert!(content(&sent[1]).contains("Slow summary."));
    assert_eq!(content(sent.last().unwrap()), "Meanwhile");
    let messages = h.snapshot().await.messages;
    assert_eq!(messages.last().unwrap().text, "Answer after the summary.");
}

#[tokio::test]
async fn the_system_prompt_view_shows_the_tools_block_in_text_mode() {
    let mut h = Harness::new(PermissionMode::Ask, vec![Reply::text("Hi.")], no_window()).await;
    h.tool_mode(ToolCallMode::Text).await;
    h.send("Hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let ResponseData::SystemPrompt { prompt } = request(
        &h.app,
        Command::GetSystemPrompt {
            session_id: h.session.clone(),
        },
    )
    .await
    else {
        panic!("expected the system prompt")
    };
    assert_eq!(prompt.blocks.last().unwrap().id, "tools");
    assert_eq!(Some(&prompt.sha256), prompt.last_sent_sha256.as_ref());
    assert_eq!(content(&h.chats()[0]["messages"][0]), prompt.text);
}
