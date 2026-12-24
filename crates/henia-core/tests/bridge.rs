//! Henia's own tools for external agents, over MCP: the server, its tokens, the stdio
//! relay, the `mcpServers` an agent gets, and calls that run as Henia's own engine's
//! would (questions, cards, secrets). The agent is the scripted one in `support/mock_acp.rs`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, Event, PermissionDecision, PermissionKind, PermissionMode,
    PermissionRequest, ResponseData, Role, SecretInput, SecretKind, SecretScope, ToolResult,
    TurnEnd, WaitState,
};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

const NAMES: &[&str] = &[
    "henia_ask_owner",
    "henia_search_skills",
    "henia_load_skill",
    "henia_review_feedback",
    "henia_delegate",
    "henia_sessions",
    "henia_wait_for",
    "henia_my_budget",
    "henia_merge_queue",
    "henia_schedule",
    "henia_list_secrets",
    "henia_run_with_secrets",
    "henia_board_read",
    "henia_board_post",
    "henia_board_claim",
    "henia_board_release",
    "henia_footprint",
    "henia_promises",
    "henia_more_tools",
];
const SECRET: &str = "brg-Tok3n/value+42";

/// The relay agents run: `henia-core`, or another build of Henia given in
/// `HENIA_TEST_RELAY` (the desktop app as installed, say).
fn relay() -> PathBuf {
    std::env::var_os("HENIA_TEST_RELAY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_henia-core")))
}

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    project: TempDir,
    data: TempDir,
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Bench {
    fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        app.set_bridge_exe(relay());
        let events = app.subscribe();
        Self {
            app,
            events,
            seen: Vec::new(),
            project,
            data,
        }
    }

    /// A session on the mock agent, started, with what the agent got in `session/new`.
    async fn session(&mut self, args: &[&str], mode: PermissionMode) -> (String, Value) {
        let n = rand_suffix();
        let record = self.project.path().join(format!("given-{n}.json"));
        let mut all: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        all.extend(["--record".to_string(), record.display().to_string()]);
        let agent = CustomAgent {
            id: format!("mock{n}"),
            name: "Mock agent".into(),
            command: env!("CARGO_BIN_EXE_mock_acp").into(),
            args: all,
        };
        request(&self.app, Command::SaveCustomAgent { agent }).await;
        let create = Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: self.project.path().to_string_lossy().into_owned(),
            agent_id: Some(format!("mock{n}")),
        };
        let ResponseData::Session { session } = request(&self.app, create).await else {
            panic!("expected a session")
        };
        let id = session.info.id;
        self.until(&id, |e| {
            matches!(e, Event::SessionUpdated { session } if session.engine.henia_tools.is_some())
        })
        .await;
        request(
            &self.app,
            Command::SetPermissionMode {
                session_id: id.clone(),
                mode,
            },
        )
        .await;
        let given = fs::read_to_string(&record).expect("the agent kept session/new");
        (id, serde_json::from_str(&given).unwrap())
    }

    async fn send(&self, session: &str, text: &str) {
        request(
            &self.app,
            Command::SendMessage {
                delivery: None,
                session_id: session.into(),
                text: text.into(),
            },
        )
        .await;
    }

    async fn until(&mut self, session: &str, wanted: impl Fn(&Event) -> bool) -> Event {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(60), self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel closed");
            self.seen.push((id.clone(), event.clone()));
            if let Event::Error { message } = &event {
                if id == session {
                    panic!("error: {message}");
                }
            }
            if id == session && wanted(&event) {
                return event;
            }
        }
    }

    async fn permission(&mut self, session: &str) -> PermissionRequest {
        match self
            .until(session, |e| matches!(e, Event::PermissionRequested { .. }))
            .await
        {
            Event::PermissionRequested { request } => request,
            _ => unreachable!(),
        }
    }

    async fn resolve(&self, session: &str, ask: &PermissionRequest, decision: PermissionDecision) {
        request(
            &self.app,
            Command::ResolvePermission {
                session_id: session.into(),
                request_id: ask.request_id.clone(),
                decision,
            },
        )
        .await;
    }

    async fn turn_end(&mut self, session: &str) -> TurnEnd {
        match self
            .until(session, |e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    fn of(&self, session: &str) -> Vec<&Event> {
        self.seen
            .iter()
            .filter(|(id, _)| id == session)
            .map(|(_, e)| e)
            .collect()
    }

    /// What the agent answered: the JSON its last message carries.
    fn answer(&self, session: &str) -> Value {
        let text: String = self
            .of(session)
            .iter()
            .filter_map(|e| match e {
                Event::TextDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let start = text.rfind("{\"permission\"").expect("the agent's answer");
        serde_json::from_str(&text[start..]).unwrap()
    }
}

fn rand_suffix() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static N: AtomicUsize = AtomicUsize::new(1000);
    N.fetch_add(1, Ordering::Relaxed)
}

fn server(given: &Value) -> Value {
    given["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "henia")
        .cloned()
        .expect("the henia server")
}

#[tokio::test]
async fn cancelling_a_tool_question_clears_the_pending_request_and_waiting_status() {
    let mut b = Bench::new();
    // Full access asks nothing about sites: it would open a real browser instead.
    let (session, given) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let henia = server(&given);
    let url = henia["url"].as_str().unwrap().to_string();
    let auth = henia["headers"][0]["value"].as_str().unwrap().to_string();
    let waiting = tokio::spawn({
        let (url, auth) = (url.clone(), auth.clone());
        async move {
            let mut message = call("henia_ui_check", json!({"url":"http://127.0.0.1:5224/"}));
            message["id"] = json!(77);
            post(&url, Some(&auth), message, &[]).await
        }
    });
    let ask = b.permission(&session).await;
    assert_eq!(ask.kind, PermissionKind::Site);
    let cancel =
        json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":77}});
    assert_eq!(post(&url, Some(&auth), cancel, &[]).await.0, 202);
    let _ = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    let ResponseData::Session { session } = request(
        &b.app,
        Command::GetSession {
            session_id: session,
        },
    )
    .await
    else {
        panic!("expected session")
    };
    assert!(
        session.pending_permission.is_none(),
        "cancelled tool left an invisible pending question"
    );
    assert_ne!(
        session.info.state,
        henia_protocol::SessionState::WaitingForUser
    );
}

#[tokio::test]
async fn an_agent_over_http_calls_a_henia_tool_with_henias_question_and_card() {
    let mut b = Bench::new();
    let (session, given) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let henia = server(&given);
    assert_eq!(henia["type"], "http");
    let url = henia["url"].as_str().unwrap();
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    assert!(henia["headers"][0]["value"]
        .as_str()
        .unwrap()
        .starts_with("Bearer "));

    b.send(
        &session,
        r#"bridge henia_schedule {"action":"create","prompt":"look again","delay_minutes":30}"#,
    )
    .await;
    // Henia's own question for a stored prompt, on the agent's card. The agent's own
    // question about the MCP call was answered without the user.
    let ask = b.permission(&session).await;
    assert_eq!(ask.call_id, "b1");
    assert_eq!(ask.tool, "schedule");
    assert_eq!(ask.kind, PermissionKind::Command);
    assert!(ask.command.as_deref().unwrap().contains("look again"));
    b.resolve(&session, &ask, PermissionDecision::AllowOnce)
        .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);

    let events = b.of(&session);
    let asked = events
        .iter()
        .filter(|e| matches!(e, Event::PermissionRequested { .. }))
        .count();
    assert_eq!(asked, 1, "one question, Henia's");
    let started: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallStarted {
                call_id,
                name,
                title,
                ..
            } => Some((call_id.clone(), name.clone(), title.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![("b1".into(), "schedule".into(), None)]);
    let finished: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallFinished {
                call_id,
                result: ToolResult::Text { text },
                is_error,
            } => Some((call_id.clone(), text.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(finished.len(), 1, "{finished:?}");
    assert_eq!(finished[0].0, "b1");
    assert!(finished[0].1.starts_with("Scheduled"), "{}", finished[0].1);
    assert!(!finished[0].2);

    let answer = b.answer(&session);
    assert_eq!(answer["permission"], "a1");
    assert_eq!(answer["transport"], "http");
    assert_eq!(answer["server"], "henia");
    assert_eq!(answer["tools"], json!(NAMES));
    assert_eq!(answer["result"]["isError"], false);
    assert!(answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .starts_with("Scheduled"));

    let ResponseData::Session { session: snapshot } = request(
        &b.app,
        Command::GetSession {
            session_id: session.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(snapshot.info.engine.henia_tools, Some(true));
    let results = snapshot
        .messages
        .iter()
        .filter(|m| m.role == Role::Tool && m.tool_call_id.as_deref() == Some("b1"))
        .count();
    assert_eq!(results, 1, "one stored result for the call");
}

#[tokio::test]
async fn unlisted_tools_are_described_and_called_through_more_tools() {
    let mut b = Bench::new();
    let (session, _) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    // Asking for the parameters answers at once and leaves no card.
    b.send(
        &session,
        r#"bridge henia_more_tools {"tool":"henia_serial"}"#,
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let answer = b.answer(&session);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    let described: Value = serde_json::from_str(text).unwrap();
    assert_eq!(described["name"], "henia_serial");
    assert_eq!(described["inputSchema"]["required"], json!(["action"]));
    assert!(!b
        .of(&session)
        .iter()
        .any(|e| matches!(e, Event::ToolCallStarted { .. })));

    // A call runs as the tool it names, on Henia's card for it.
    b.send(
        &session,
        r#"bridge henia_more_tools {"tool":"henia_app_logs","arguments":{}}"#,
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let started: Vec<_> = b
        .of(&session)
        .iter()
        .filter_map(|e| match e {
            Event::ToolCallStarted { call_id, name, .. } => Some((call_id.clone(), name.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(started, vec![("b1".into(), "app_logs".into())]);
    let asked = b
        .of(&session)
        .iter()
        .filter(|e| matches!(e, Event::PermissionRequested { .. }))
        .count();
    assert_eq!(
        asked, 0,
        "the agent's question was answered without the user"
    );
}

#[tokio::test]
async fn an_agent_without_http_reaches_the_tools_through_the_stdio_relay() {
    let mut b = Bench::new();
    let (session, given) = b.session(&[], PermissionMode::Ask).await;
    let henia = server(&given);
    assert!(henia.get("type").is_none(), "a stdio server: {henia}");
    assert_eq!(henia["command"], relay().display().to_string());
    assert_eq!(henia["args"], json!(["--mcp-bridge"]));
    let env: Vec<&str> = henia["env"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(env, ["HENIA_BRIDGE_URL", "HENIA_BRIDGE_TOKEN"]);

    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let number = port.local_addr().unwrap().port();
    b.send(
        &session,
        &format!(
            r#"bridge henia_wait_for {{"conditions":[{{"kind":"port","port":{number}}}],"timeout_seconds":20}}"#
        ),
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let events = b.of(&session);
    // The wait line belongs to the agent's card.
    let met = events.iter().any(|e| {
        matches!(e, Event::WaitUpdated { wait } if wait.call_id == "b1" && wait.state == WaitState::Met)
    });
    assert!(met, "{events:?}");
    let answer = b.answer(&session);
    assert_eq!(answer["transport"], "stdio");
    assert_eq!(answer["tools"], json!(NAMES));
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    drop(port);
}

async fn post(url: &str, auth: Option<&str>, body: Value, extra: &[(&str, &str)]) -> (u16, Value) {
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut request = client.post(url).json(&body);
    if let Some(auth) = auth {
        request = request.header("Authorization", auth);
    }
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

fn listed(b: &Bench, session: &str) -> usize {
    b.of(session)
        .iter()
        .filter(|e| matches!(e, Event::ToolCallStarted { name, .. } if name == "list_secrets"))
        .count()
}

fn call(name: &str, arguments: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": name, "arguments": arguments } })
}

#[tokio::test]
async fn each_token_works_for_its_own_session_only() {
    let mut b = Bench::new();
    let (first, given) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let (second, other) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let (url, auth) = {
        let s = server(&given);
        (
            s["url"].as_str().unwrap().to_string(),
            s["headers"][0]["value"].as_str().unwrap().to_string(),
        )
    };
    let other_auth = server(&other)["headers"][0]["value"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(server(&other)["url"], url.as_str(), "one server");
    assert_ne!(auth, other_auth, "a token per session");

    let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } });
    // Refused: no token, a wrong one, a page of another site.
    assert_eq!(post(&url, None, init.clone(), &[]).await.0, 403);
    assert_eq!(
        post(&url, Some("Bearer not-the-token"), init.clone(), &[])
            .await
            .0,
        403
    );
    assert_eq!(
        post(
            &url,
            Some(&auth),
            init.clone(),
            &[("Origin", "https://evil.example")]
        )
        .await
        .0,
        403
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = client.get(&url).header("Authorization", &auth);
    assert_eq!(get.send().await.unwrap().status().as_u16(), 405);

    let (status, init) = post(&url, Some(&auth), init, &[]).await;
    assert_eq!(status, 200);
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "henia");
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" });
    let (_, list) = post(&url, Some(&auth), list, &[]).await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, NAMES);
    for tool in tools {
        assert!(tool["inputSchema"]["type"] == "object", "{tool}");
        let description = tool["description"].as_str().unwrap();
        assert!(
            !description.is_empty() && description.len() < 500,
            "{description}"
        );
        assert!(!description.contains('\u{2014}') && !description.contains('\u{2013}'));
    }

    // A call runs in the session of its token.
    let (_, answer) = post(
        &url,
        Some(&auth),
        call("henia_list_secrets", json!({})),
        &[],
    )
    .await;
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    b.until(&first, |e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    assert_eq!(listed(&b, &first), 1);
    assert_eq!(listed(&b, &second), 0);
    post(
        &url,
        Some(&other_auth),
        call("henia_list_secrets", json!({})),
        &[],
    )
    .await;
    b.until(&second, |e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    assert_eq!(listed(&b, &first), 1);
    assert_eq!(listed(&b, &second), 1);

    // The agent cancels a call that waits: it ends at once, its wait line says so.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let waiting = tokio::spawn({
        let (url, auth) = (url.clone(), auth.clone());
        async move {
            let mut wait = call(
                "henia_wait_for",
                json!({ "conditions": [{ "kind": "port", "port": port }], "timeout_seconds": 120 }),
            );
            wait["id"] = json!(9);
            post(&url, Some(&auth), wait, &[]).await
        }
    });
    b.until(
        &first,
        |e| matches!(e, Event::WaitUpdated { wait } if wait.state == WaitState::Waiting),
    )
    .await;
    let cancel = json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": 9 } });
    assert_eq!(post(&url, Some(&auth), cancel, &[]).await.0, 202);
    let (status, answer) = tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .expect("the cancelled call ended")
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(answer["id"], 9);
    b.until(
        &first,
        |e| matches!(e, Event::WaitUpdated { wait } if wait.state == WaitState::Cancelled),
    )
    .await;

    // Computer Use stays off until enabled in Settings.
    let (_, computer) = post(
        &url,
        Some(&auth),
        call("henia_computer", json!({ "action": "screenshot" })),
        &[],
    )
    .await;
    assert_eq!(computer["result"]["isError"], true);
    assert!(computer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("off"));
    // Henia's shell only for commands with secrets.
    let (_, plain) = post(
        &url,
        Some(&auth),
        call("henia_run_with_secrets", json!({ "command": "echo hi" })),
        &[],
    )
    .await;
    assert_eq!(plain["result"]["isError"], true);
    assert!(plain["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("your own shell"));
}

fn has_secret(path: &Path) -> bool {
    // The portable vault keeps the values themselves in secrets.json.
    walk(path)
        .iter()
        .filter(|f| !f.ends_with("secrets.json"))
        .any(|file| {
            fs::read(file)
                .map(|bytes| String::from_utf8_lossy(&bytes).contains(SECRET))
                .unwrap_or(false)
        })
}

fn walk(path: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if let Ok(entries) = fs::read_dir(path) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                files.extend(walk(&path));
            } else {
                files.push(path);
            }
        }
    }
    files
}

#[tokio::test]
async fn a_secret_goes_into_the_command_and_comes_back_scrubbed() {
    let mut b = Bench::new();
    let (session, _) = b.session(&["--mcp-http"], PermissionMode::FullAccess).await;
    let input = SecretInput {
        id: None,
        name: "BRIDGE_TOKEN".into(),
        description: "Deploys".into(),
        scope: SecretScope::Project {
            path: b.project.path().to_string_lossy().into_owned(),
        },
        kind: SecretKind::Text,
        value: Some(SECRET.into()),
        allowed_commands: Vec::new(),
        allowed_domains: Vec::new(),
    };
    request(&b.app, Command::SaveSecret { secret: input }).await;
    b.send(
        &session,
        r#"bridge henia_run_with_secrets {"command":"echo \"v={{secret:BRIDGE_TOKEN}}\"; echo \"v={{secret:BRIDGE_TOKEN}}\" > got.txt"}"#,
    )
    .await;
    // Asked on the first use, even with full access.
    let ask = b.permission(&session).await;
    assert_eq!(ask.kind, PermissionKind::Secret);
    assert_eq!(ask.call_id, "b1");
    b.resolve(&session, &ask, PermissionDecision::AllowOnce)
        .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);

    // The command got the value.
    let written = fs::read(b.project.path().join("got.txt")).unwrap();
    let written = String::from_utf8_lossy(&written).replace('\0', "");
    assert!(written.contains(SECRET), "{written:?}");
    // The agent, the feed and the history got the placeholder.
    let answer = b.answer(&session);
    let text = answer["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("v={{secret:BRIDGE_TOKEN}}"), "{text}");
    assert!(!answer.to_string().contains(SECRET));
    for (_, event) in &b.seen {
        let shown = serde_json::to_string(event).unwrap();
        assert!(!shown.contains(SECRET), "{shown}");
    }
    fs::remove_file(b.project.path().join("got.txt")).unwrap();
    assert!(!has_secret(b.data.path()), "nothing stored holds the value");
}

#[tokio::test]
async fn a_call_only_titled_like_a_henia_tool_still_asks_the_user() {
    let mut b = Bench::new();
    let (session, _) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    b.send(&session, "spoof").await;
    let ask = b.permission(&session).await;
    assert_eq!(ask.call_id, "s9");
    assert_eq!(ask.kind, PermissionKind::Command);
    b.resolve(&session, &ask, PermissionDecision::Deny).await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let text: String = b
        .of(&session)
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(text.contains("spoof answer r1"), "{text}");
    // Its card is the agent's own, under the agent's name for it.
    let card = b.of(&session).into_iter().any(|e| {
        matches!(e, Event::ToolCallStarted { call_id, name, .. } if call_id == "s9" && name == "Bash")
    });
    assert!(card);
}

#[tokio::test]
async fn an_agents_question_waits_or_answers_by_message() {
    let mut b = Bench::new();
    let (session, _) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    for (wait, text) in [(true, "yes"), (false, "later")] {
        b.send(
            &session,
            &format!(r#"bridge henia_ask_owner {{"question":"Ship it?","wait":{wait}}}"#),
        )
        .await;
        let Event::QuestionAsked { question } = b
            .until(&session, |e| matches!(e, Event::QuestionAsked { .. }))
            .await
        else {
            unreachable!()
        };
        assert_eq!(question.call_id, "b1");
        if !wait {
            assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
        }
        let answer = Command::AnswerQuestion {
            session_id: session.clone(),
            question_id: question.id,
            answer: Some(text.into()),
        };
        request(&b.app, answer).await;
        assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
        let all: String = b
            .of(&session)
            .iter()
            .filter_map(|e| match e {
                Event::TextDelta { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        if wait {
            assert!(all.contains("The owner answered: yes"), "{all}");
        } else {
            assert!(all.contains("echo: > Ship it?"), "{all}");
        }
        b.seen.clear();
    }
}

#[tokio::test]
async fn a_background_wait_tells_the_agent_in_a_turn_of_its_own() {
    let mut b = Bench::new();
    let (session, _) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = free.local_addr().unwrap().port();
    drop(free);
    b.send(
        &session,
        &format!(
            r#"bridge henia_wait_for {{"conditions":[{{"kind":"port","port":{port}}}],"timeout_seconds":60,"background":true}}"#
        ),
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let answer = b.answer(&session);
    assert!(answer["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("background"));
    // The port opens: the wait ends and its message goes to the agent as a new prompt.
    let open = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap();
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let text: String = b
        .of(&session)
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert!(text.contains("echo: [Background wait"), "{text}");
    assert!(text.contains(&format!("port {port} is open")), "{text}");
    drop(open);
}

#[tokio::test]
async fn a_schedule_takes_a_chain_of_engines_it_can_start() {
    let mut b = Bench::new();
    let (session, given) = b.session(&["--mcp-http"], PermissionMode::FullAccess).await;
    let s = server(&given);
    let (url, auth) = (
        s["url"].as_str().unwrap().to_string(),
        s["headers"][0]["value"].as_str().unwrap().to_string(),
    );
    let agent = b
        .of(&session)
        .iter()
        .find_map(|e| match e {
            Event::SessionUpdated { session } => session.engine.agent_id.clone(),
            _ => None,
        })
        .unwrap();
    let (_, unknown) = post(
        &url,
        Some(&auth),
        call(
            "henia_schedule",
            json!({ "action": "create", "prompt": "x", "delay_minutes": 30, "chain": [{ "agent_id": "no-such-agent" }] }),
        ),
        &[],
    )
    .await;
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    assert!(unknown.to_string().contains("no-such-agent"));
    let (_, made) = post(
        &url,
        Some(&auth),
        call(
            "henia_schedule",
            json!({ "action": "create", "prompt": "x", "delay_minutes": 30, "mode": "new_session", "chain": [{ "agent_id": agent }] }),
        ),
        &[],
    )
    .await;
    assert_eq!(made["result"]["isError"], false, "{made}");
    let (_, list) = post(
        &url,
        Some(&auth),
        call("henia_schedule", json!({ "action": "list" })),
        &[],
    )
    .await;
    let text = list["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains(&format!("engines {agent}")), "{text}");
}

/// A request of the protocol without a handshake.
fn modern(method: &str, mut params: Value) -> Value {
    params["_meta"] = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo": { "name": "t", "version": "1" },
        "io.modelcontextprotocol/clientCapabilities": {}
    });
    json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params })
}

#[tokio::test]
async fn clients_without_a_handshake_are_served_beside_the_others() {
    let mut b = Bench::new();
    let (session, given) = b.session(&["--mcp-http"], PermissionMode::Ask).await;
    let entry = server(&given);
    let url = entry["url"].as_str().unwrap().to_string();
    let auth = entry["headers"][0]["value"].as_str().unwrap().to_string();
    let send = |body: Value, headers: Vec<(&'static str, &'static str)>| {
        let (url, auth) = (url.clone(), auth.clone());
        async move { post(&url, Some(&auth), body, &headers).await }
    };
    let version = ("MCP-Protocol-Version", "2026-07-28");

    let discover = || modern("server/discover", json!({}));
    let headers = vec![version, ("Mcp-Method", "server/discover")];
    let (status, found) = send(discover(), headers.clone()).await;
    assert_eq!(status, 200);
    let result = &found["result"];
    assert_eq!(result["resultType"], "complete");
    assert_eq!(result["supportedVersions"][0], "2026-07-28");
    assert_eq!(result["cacheScope"], "private");
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "henia"
    );

    let listed_tools = send(
        modern("tools/list", json!({})),
        vec![version, ("Mcp-Method", "tools/list")],
    )
    .await
    .1;
    let names: Vec<&Value> = listed_tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| &t["name"])
        .collect();
    assert_eq!(names, NAMES);
    assert!(listed_tools["result"]["ttlMs"].is_u64());

    let use_tool = || {
        modern(
            "tools/call",
            json!({ "name": "henia_list_secrets", "arguments": {} }),
        )
    };
    let named = vec![
        version,
        ("Mcp-Method", "tools/call"),
        ("Mcp-Name", "henia_list_secrets"),
    ];
    let (status, answer) = send(use_tool(), named).await;
    assert_eq!(status, 200);
    assert_eq!(answer["result"]["isError"], false, "{answer}");
    assert_eq!(answer["result"]["resultType"], "complete");
    b.until(&session, |e| matches!(e, Event::ToolCallFinished { .. }))
        .await;
    assert_eq!(listed(&b, &session), 1);

    // Headers that say something else than the body, or nothing.
    for headers in [
        vec![version, ("Mcp-Method", "tools/call")],
        vec![
            version,
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "henia_schedule"),
        ],
        vec![
            ("Mcp-Method", "tools/call"),
            ("Mcp-Name", "henia_list_secrets"),
        ],
    ] {
        let (status, answer) = send(use_tool(), headers).await;
        assert_eq!((status, &answer["error"]["code"]), (400, &json!(-32020)));
    }
    let mut later = discover();
    later["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2031-01-01");
    let headers_later = vec![
        ("MCP-Protocol-Version", "2031-01-01"),
        ("Mcp-Method", "server/discover"),
    ];
    let (status, answer) = send(later, headers_later).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!(-32022)));
    assert_eq!(answer["error"]["data"]["supported"][0], "2026-07-28");
    let mut bare = discover();
    bare["params"]["_meta"]
        .as_object_mut()
        .unwrap()
        .remove("io.modelcontextprotocol/clientCapabilities");
    let (status, answer) = send(bare, headers).await;
    assert_eq!((status, &answer["error"]["code"]), (400, &json!(-32602)));
    let (status, answer) = send(
        modern("ping", json!({})),
        vec![version, ("Mcp-Method", "ping")],
    )
    .await;
    assert_eq!((status, &answer["error"]["code"]), (404, &json!(-32601)));
    assert_eq!(listed(&b, &session), 1, "nothing refused has run");
}

#[tokio::test]
async fn the_stdio_relay_serves_both_protocols() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut b = Bench::new();
    let (session, given) = b.session(&[], PermissionMode::Ask).await;
    let entry = server(&given);
    let mut command = tokio::process::Command::new(entry["command"].as_str().unwrap());
    command.args(
        entry["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a.as_str().unwrap()),
    );
    for var in entry["env"].as_array().unwrap() {
        command.env(
            var["name"].as_str().unwrap(),
            var["value"].as_str().unwrap(),
        );
    }
    let mut relay = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut stdin = relay.stdin.take().unwrap();
    let mut lines = BufReader::new(relay.stdout.take().unwrap()).lines();
    let mut unknown = modern("tools/list", json!({}));
    unknown["params"]["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("1900-01-01");
    let legacy = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-11-25" } });
    let mut answers = Vec::new();
    for message in [modern("server/discover", json!({})), unknown, legacy] {
        stdin
            .write_all(format!("{message}\n").as_bytes())
            .await
            .unwrap();
        let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line());
        let line = line.await.unwrap().unwrap().unwrap();
        answers.push(serde_json::from_str::<Value>(&line).unwrap());
    }
    assert_eq!(answers[0]["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(answers[1]["error"]["code"], -32022);
    assert_eq!(answers[2]["result"]["protocolVersion"], "2025-11-25");

    // A cancel that carries the version too stops the call that waits.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let arguments =
        json!({ "conditions": [{ "kind": "port", "port": port }], "timeout_seconds": 120 });
    let mut wait = modern(
        "tools/call",
        json!({ "name": "henia_wait_for", "arguments": arguments }),
    );
    wait["id"] = json!(9);
    stdin
        .write_all(format!("{wait}\n").as_bytes())
        .await
        .unwrap();
    b.until(
        &session,
        |e| matches!(e, Event::WaitUpdated { wait } if wait.state == WaitState::Waiting),
    )
    .await;
    let mut cancel = modern("notifications/cancelled", json!({ "requestId": 9 }));
    cancel.as_object_mut().unwrap().remove("id");
    stdin
        .write_all(format!("{cancel}\n").as_bytes())
        .await
        .unwrap();
    let line = tokio::time::timeout(Duration::from_secs(10), lines.next_line());
    let line = line
        .await
        .expect("the cancelled call ended")
        .unwrap()
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 9);
}
