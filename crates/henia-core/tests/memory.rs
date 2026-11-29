//! Long-term memory (GAIM) against a local stand-in: an MCP server behind OAuth with
//! GAIM's tools.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    AgentMemory, Command, CustomAgent, Event, McpServerInput, McpTransport, MemoryState,
    MemoryStatus, PermissionDecision, PermissionMode, ProviderInput, ProviderKind, ResponseData,
    RunTarget, SystemPromptView,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;

#[derive(Default)]
struct Gaim {
    base: String,
    valid_token: String,
    /// The refresh token no longer works either: the sign-in has really expired.
    refresh_dead: bool,
    calls: Vec<String>,
    /// What `memory_usage` answers; `None`: an older server without the tool.
    usage: Option<Value>,
    /// The plan is full: `memory_save` is refused with `limit_reached`.
    full: bool,
    tool_auth_error: bool,
}

type S = Arc<Mutex<Gaim>>;

/// GAIM as Henia sees it: protected resource metadata, an authorization server with client
/// registration and PKCE, and the memory tools.
async fn gaim() -> (String, S) {
    async fn resource(State(s): State<S>) -> Json<Value> {
        let base = s.lock().unwrap().base.clone();
        Json(
            json!({ "resource": format!("{base}/mcp"), "authorization_servers": [base], "scopes_supported": ["memory.read", "memory.write"] }),
        )
    }
    async fn metadata(State(s): State<S>) -> Json<Value> {
        let base = s.lock().unwrap().base.clone();
        Json(json!({
            "issuer": base, "authorization_endpoint": format!("{base}/oauth/authorize"),
            "token_endpoint": format!("{base}/oauth/token"), "registration_endpoint": format!("{base}/oauth/register"),
            "code_challenge_methods_supported": ["S256"], "token_endpoint_auth_methods_supported": ["none"]
        }))
    }
    async fn register() -> Json<Value> {
        Json(json!({ "client_id": "henia" }))
    }
    async fn authorize(Query(q): Query<HashMap<String, String>>) -> Redirect {
        Redirect::to(&format!(
            "{}?code=code-1&state={}",
            q["redirect_uri"], q["state"]
        ))
    }
    async fn token(State(s): State<S>, body: String) -> Response {
        let mut g = s.lock().unwrap();
        if body.contains("grant_type=refresh_token") && g.refresh_dead {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant" })),
            )
                .into_response();
        }
        g.valid_token = "memory-access-token-1".into();
        Json(
            json!({ "access_token": "memory-access-token-1", "refresh_token": "memory-refresh-1" }),
        )
        .into_response()
    }
    async fn mcp(State(s): State<S>, headers: HeaderMap, Json(message): Json<Value>) -> Response {
        let (valid, base, usage, full) = {
            let g = s.lock().unwrap();
            (
                format!("Bearer {}", g.valid_token),
                g.base.clone(),
                g.usage.clone(),
                g.full,
            )
        };
        let given = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if valid == "Bearer " || given != valid {
            if s.lock().unwrap().tool_auth_error && message["method"] == "tools/call" {
                return Json(json!({"jsonrpc":"2.0","id":message["id"],"result":{"isError":true,"content":[{"type":"text","text":"Authentication required"}]}})).into_response();
            }
            return Response::builder()
                .status(401)
                .header(
                    "www-authenticate",
                    format!(
                        "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\""
                    ),
                )
                .body(Body::empty())
                .unwrap();
        }
        let Some(id) = message.get("id").cloned() else {
            return StatusCode::ACCEPTED.into_response();
        };
        let tool = |name: &str| json!({ "name": name, "description": name, "inputSchema": { "type": "object" } });
        let result = match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "gaim", "version": "1" } })
            }
            "tools/list" => {
                let mut tools = vec![
                    tool("memory_search"),
                    tool("memory_get"),
                    tool("memory_get_project"),
                    tool("memory_save"),
                    tool("memory_update"),
                    tool("memory_delete"),
                ];
                if usage.is_some() {
                    tools.push(tool("memory_usage"));
                }
                json!({ "tools": tools })
            }
            "tools/call" => {
                let name = message["params"]["name"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                s.lock().unwrap().calls.push(name.clone());
                match name.as_str() {
                    "memory_usage" => {
                        let usage = usage.clone().unwrap_or(Value::Null);
                        json!({ "content": [{ "type": "text", "text": usage.to_string() }], "structuredContent": usage })
                    }
                    "memory_save" if full => {
                        let text = json!({ "error": { "code": "limit_reached", "message": "The plan is full.", "upgrade_url": "https://gaim.test/upgrade" } });
                        json!({ "content": [{ "type": "text", "text": text.to_string() }], "isError": true })
                    }
                    _ => json!({ "content": [{ "type": "text", "text": format!("{name} done") }] }),
                }
            }
            _ => json!({ "resources": [], "prompts": [] }),
        };
        Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
    }
    let state: S = Arc::default();
    let router = Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/register", post(register))
        .route("/oauth/authorize", get(authorize))
        .route("/oauth/token", post(token))
        .route("/mcp", post(mcp))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    state.lock().unwrap().base = base.clone();
    (base, state)
}

struct Bench {
    app: Arc<App>,
    gaim: S,
    data: TempDir,
    project: TempDir,
    url: String,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn open(data: &TempDir, url: &str) -> Arc<App> {
    std::env::set_var("HENIA_NO_BROWSER", "1");
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    app.set_memory_url(url).unwrap();
    app
}

impl Bench {
    async fn new() -> Self {
        let (base, gaim) = gaim().await;
        let data = tempfile::tempdir().unwrap();
        let url = format!("{base}/mcp");
        Self {
            app: open(&data, &url),
            gaim,
            data,
            project: tempfile::tempdir().unwrap(),
            url,
        }
    }

    async fn memory(&self, command: Command) -> MemoryStatus {
        match ok(&self.app, command).await {
            ResponseData::Memory { memory } => memory,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// Waits until the state is no longer "signing in".
    async fn settled(&self) -> MemoryStatus {
        for _ in 0..300 {
            let status = self.memory(Command::GetMemory).await;
            if status.state != MemoryState::SigningIn {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("memory stayed in signing_in")
    }

    /// Turns memory on and signs in the way a browser would.
    async fn sign_in(&self) -> MemoryStatus {
        let started = self.memory(Command::EnableMemory).await;
        assert_eq!(started.state, MemoryState::SigningIn);
        let url = started.sign_in_url.expect("the sign-in page");
        let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
        assert!(page.contains("signed in"));
        let status = self.settled().await;
        assert_eq!(status.state, MemoryState::Connected, "{:?}", status.error);
        status
    }

    async fn session(&self, mock: &MockServer) -> String {
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "p".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: None,
            role: Default::default(),
        };
        ok(&self.app, Command::SaveProvider { provider }).await;
        let create = Command::CreateSession {
            group_id: None,
            project_path: self.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "m".into(),
            }),
        };
        let ResponseData::Session { session } = ok(&self.app, create).await else {
            panic!()
        };
        session.info.id
    }

    async fn prompt(&self, session: &str) -> SystemPromptView {
        match ok(
            &self.app,
            Command::GetSystemPrompt {
                session_id: session.into(),
            },
        )
        .await
        {
            ResponseData::SystemPrompt { prompt } => prompt,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// One turn; returns the tools asked about, answering "once".
    async fn turn(&self, session: &str) -> Vec<String> {
        let mut events = self.app.subscribe();
        ok(
            &self.app,
            Command::SendMessage {
                session_id: session.into(),
                text: "Go".into(),
                delivery: None,
            },
        )
        .await;
        let mut asked = Vec::new();
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("timed out")
                .unwrap();
            match event {
                Event::PermissionRequested { request } if id == session => {
                    asked.push(request.tool.clone());
                    ok(
                        &self.app,
                        Command::ResolvePermission {
                            session_id: session.into(),
                            request_id: request.request_id,
                            decision: PermissionDecision::AllowOnce,
                        },
                    )
                    .await;
                }
                Event::TurnFinished { .. } if id == session => return asked,
                _ => {}
            }
        }
    }
}

fn system_message(request: &Value) -> String {
    request["messages"][0]["content"]
        .as_str()
        .unwrap()
        .to_string()
}

fn tool_names(request: &Value) -> Vec<String> {
    request["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn memory_signs_in_and_its_block_goes_to_the_model_exactly_as_shown() {
    let b = Bench::new().await;
    assert_eq!(b.memory(Command::GetMemory).await.state, MemoryState::Off);
    let mock = MockServer::start(vec![Reply::text("Off."), Reply::text("On.")]).await;
    let session = b.session(&mock).await;
    let before = b.prompt(&session).await;
    assert!(
        !before.blocks.iter().any(|block| block.id == "memory"),
        "no block while off"
    );
    b.turn(&session).await;

    let status = b.sign_in().await;
    let names: Vec<&str> = status.tools.iter().map(|t| t.full_name.as_str()).collect();
    assert!(names.contains(&"mcp__memory__memory_search"), "{names:?}");
    // It is a feature of its own, not a row among the connectors.
    let ResponseData::McpServers { servers } = ok(&b.app, Command::ListMcpServers).await else {
        panic!()
    };
    assert!(servers.is_empty());

    let shown = b.prompt(&session).await;
    let block = shown
        .blocks
        .iter()
        .find(|block| block.id == "memory")
        .expect("the block");
    assert_eq!(block.title, "Long-term memory");
    assert_eq!(block.text, status.default_prompt);
    for tool in [
        "mcp__memory__memory_search",
        "mcp__memory__memory_get",
        "mcp__memory__memory_save",
        "mcp__memory__memory_update",
        "mcp__memory__memory_delete",
    ] {
        assert!(block.text.contains(tool), "the block names {tool}");
    }
    assert!(!block.text.contains(['\u{2014}', '\u{2013}']));
    // The environment block stays last.
    assert_eq!(shown.blocks.last().unwrap().id, "environment");
    b.turn(&session).await;
    let sent = &mock.requests()[1].body;
    assert_eq!(
        system_message(sent),
        shown.text,
        "byte for byte what was shown"
    );
    assert!(tool_names(sent).contains(&"mcp__memory__memory_search".to_string()));
    let events = serde_json::to_string(
        &b.app
            .handle(Command::GetSession {
                session_id: session,
            })
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        !events.contains("memory-access-token"),
        "the token never travels"
    );
}

#[tokio::test]
async fn reading_memory_never_asks_and_writing_follows_the_usual_rules() {
    let b = Bench::new().await;
    b.sign_in().await;
    let calls = |n: &str| {
        Reply::tool_calls(&[
            ("c1", "mcp__memory__memory_search", "{\"query\":\"x\"}"),
            ("c2", "mcp__memory__memory_get", "{\"ids\":[1]}"),
            ("c3", "mcp__memory__memory_save", n),
        ])
    };
    let mock = MockServer::start(vec![
        calls("{\"content\":\"a\"}"),
        Reply::text("ask done"),
        calls("{\"content\":\"b\"}"),
        Reply::text("auto done"),
        calls("{\"content\":\"c\"}"),
        Reply::text("plan done"),
    ])
    .await;
    let session = b.session(&mock).await;
    for (mode, asked) in [
        (PermissionMode::Ask, vec!["mcp__memory__memory_save"]),
        (PermissionMode::Auto, vec!["mcp__memory__memory_save"]),
        (PermissionMode::Plan, vec![]),
    ] {
        ok(
            &b.app,
            Command::SetPermissionMode {
                session_id: session.clone(),
                mode,
            },
        )
        .await;
        assert_eq!(b.turn(&session).await, asked, "{mode:?}");
    }
    let calls = b.gaim.lock().unwrap().calls.clone();
    // Plan mode reads but does not save.
    assert_eq!(calls.iter().filter(|c| *c == "memory_save").count(), 2);
    assert_eq!(calls.iter().filter(|c| *c == "memory_search").count(), 3);
}

#[tokio::test]
async fn turning_memory_off_takes_the_block_and_the_tools_away() {
    let b = Bench::new().await;
    b.sign_in().await;
    let mock = MockServer::start(vec![Reply::text("Hi.")]).await;
    let session = b.session(&mock).await;
    let off = b.memory(Command::DisableMemory).await;
    assert_eq!(off.state, MemoryState::Off);
    assert!(off.tools.is_empty());
    assert!(!b
        .prompt(&session)
        .await
        .blocks
        .iter()
        .any(|block| block.id == "memory"));
    b.turn(&session).await;
    let sent = &mock.requests()[0].body;
    assert!(!system_message(sent).contains("Long-term memory"));
    assert!(!tool_names(sent)
        .iter()
        .any(|t| t.starts_with("mcp__memory__")));
    let secrets = std::fs::read_to_string(b.data.path().join("secrets.json")).unwrap_or_default();
    assert!(
        !secrets.contains("memory-access-token"),
        "the sign-in is forgotten"
    );
}

#[tokio::test]
async fn an_expired_sign_in_is_shown_and_reconnect_signs_in_again() {
    let b = Bench::new().await;
    b.sign_in().await;
    {
        let mut g = b.gaim.lock().unwrap();
        g.valid_token = "something-else".into();
        g.refresh_dead = true;
    }
    drop(b.app.clone());
    let again = open(&b.data, &b.url);
    let mut status = None;
    for _ in 0..300 {
        let ResponseData::Memory { memory } = ok(&again, Command::GetMemory).await else {
            panic!()
        };
        if memory.state != MemoryState::SigningIn {
            status = Some(memory);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let status = status.unwrap();
    assert_eq!(status.state, MemoryState::Expired);
    assert!(status.error.is_some());
    // The refresh token is dead too, so reconnecting means signing in again.
    let ResponseData::Memory { memory } = ok(&again, Command::ReconnectMemory).await else {
        panic!()
    };
    assert_eq!(memory.state, MemoryState::SigningIn);
    reqwest::get(memory.sign_in_url.unwrap()).await.unwrap();
    for _ in 0..300 {
        let ResponseData::Memory { memory } = ok(&again, Command::GetMemory).await else {
            panic!()
        };
        if memory.state == MemoryState::Connected {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("not connected again");
}

#[tokio::test]
async fn the_block_text_can_be_edited_switched_off_and_reset() {
    let b = Bench::new().await;
    let connected = b.sign_in().await;
    let mock = MockServer::start(vec![Reply::text("1"), Reply::text("2"), Reply::text("3")]).await;
    let session = b.session(&mock).await;

    ok(
        &b.app,
        Command::SetMemoryPrompt {
            text: Some("Use memory my way.".into()),
        },
    )
    .await;
    let shown = b.prompt(&session).await;
    assert_eq!(
        shown
            .blocks
            .iter()
            .find(|block| block.id == "memory")
            .unwrap()
            .text,
        "Use memory my way."
    );
    b.turn(&session).await;
    assert_eq!(system_message(&mock.requests()[0].body), shown.text);

    ok(&b.app, Command::SetMemoryInPrompt { enabled: false }).await;
    let status = b.memory(Command::GetMemory).await;
    assert!(!status.in_prompt);
    assert_eq!(
        status.prompt, "Use memory my way.",
        "the text is kept while the block is off"
    );
    let shown = b.prompt(&session).await;
    assert!(!shown.blocks.iter().any(|block| block.id == "memory"));
    b.turn(&session).await;
    assert_eq!(system_message(&mock.requests()[1].body), shown.text);
    assert!(
        tool_names(&mock.requests()[1].body).contains(&"mcp__memory__memory_search".to_string()),
        "the tools stay"
    );

    ok(&b.app, Command::SetMemoryInPrompt { enabled: true }).await;
    ok(&b.app, Command::SetMemoryPrompt { text: None }).await;
    let status = b.memory(Command::GetMemory).await;
    assert_eq!(status.prompt, connected.default_prompt);
    let shown = b.prompt(&session).await;
    assert_eq!(
        shown
            .blocks
            .iter()
            .find(|block| block.id == "memory")
            .unwrap()
            .text,
        connected.default_prompt
    );
}

#[tokio::test]
async fn memory_cannot_be_added_again_as_a_connector() {
    std::env::set_var("HENIA_NO_BROWSER", "1");
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    for url in ["https://gaim.tech/mcp", "https://GAIM.tech/mcp/"] {
        let server = McpServerInput {
            id: None,
            name: "My memory".into(),
            enabled: true,
            transport: McpTransport::Http { url: url.into() },
            secrets: vec![],
        };
        let error = app
            .handle(Command::SaveMcpServer { server })
            .await
            .unwrap_err();
        assert!(error.contains("built in"), "{error}");
    }
    let ResponseData::McpServers { servers } = ok(&app, Command::ListMcpServers).await else {
        panic!()
    };
    assert!(servers.is_empty());
}

/// An external agent session; returns what the agent was given at `session/new`.
async fn agent_session(b: &Bench, args: &[&str]) -> (AgentMemory, Value) {
    let record = b.data.path().join("acp-new.json");
    let mut all: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    all.extend(["--record".to_string(), record.display().to_string()]);
    let agent = CustomAgent {
        id: "mock".into(),
        name: "Mock".into(),
        command: PathBuf::from(env!("CARGO_BIN_EXE_mock_acp"))
            .display()
            .to_string(),
        args: all,
    };
    ok(&b.app, Command::SaveCustomAgent { agent }).await;
    let create = Command::CreateSession {
        group_id: None,
        project_path: b.project.path().to_string_lossy().into_owned(),
        agent_id: Some("mock".into()),
        parent_id: None,
        target: None,
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!()
    };
    for _ in 0..300 {
        let ResponseData::Session { session } = ok(
            &b.app,
            Command::GetSession {
                session_id: session.info.id.clone(),
            },
        )
        .await
        else {
            panic!()
        };
        if let (Some(memory), Ok(text)) =
            (session.info.engine.memory, std::fs::read_to_string(&record))
        {
            let _ = std::fs::remove_file(&record);
            return (memory, serde_json::from_str(&text).unwrap());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the agent did not start");
}

#[tokio::test]
async fn an_external_agent_gets_memory_as_tools_and_no_instructions() {
    let b = Bench::new().await;
    b.sign_in().await;
    let (memory, given) = agent_session(&b, &["--mcp-http"]).await;
    assert_eq!(memory, AgentMemory::ToolsOnly);
    let servers = given["mcpServers"].as_array().unwrap();
    // Memory, then Henia's own tools.
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[1]["name"], "henia");
    assert_eq!(servers[0]["type"], "http");
    assert!(servers[0]["url"]
        .as_str()
        .unwrap()
        .starts_with("http://127.0.0.1:"));
    assert!(servers[0]["url"].as_str().unwrap().ends_with("/memory"));
    assert!(
        !given.to_string().contains("memory-access-token-1"),
        "GAIM credentials stay in Henia"
    );
    assert!(
        !given.to_string().contains("Long-term memory"),
        "no harness instructions"
    );

    let (memory, given) = agent_session(&b, &[]).await;
    assert_eq!(memory, AgentMemory::ToolsOnly);
    // Memory and Henia's own tools both work through the stdio relay.
    let servers = given["mcpServers"].as_array().unwrap();
    assert_eq!(servers.len(), 2);
    assert_eq!(servers[0]["name"], "memory");
    assert_eq!(servers[1]["name"], "henia");
    assert_eq!(servers[0]["args"], json!(["--mcp-bridge"]));
}

#[tokio::test]
async fn external_memory_proxy_renews_without_restarting_the_agent_or_exporting_tokens() {
    let b = Bench::new().await;
    b.sign_in().await;
    let (_, given) = agent_session(&b, &["--mcp-http"]).await;
    let server = &given["mcpServers"][0];
    let url = server["url"].as_str().unwrap();
    let auth = server["headers"][0]["value"].as_str().unwrap();
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let list: Value = client
        .post(url)
        .header("Authorization", auth)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t["name"] == "memory_search"));
    for tool_error in [false, true] {
        {
            let mut g = b.gaim.lock().unwrap();
            g.valid_token = "expired-while-the-cli-kept-running".into();
            g.tool_auth_error = tool_error;
        }
        let answer: Value = client.post(url).header("Authorization",auth).json(&json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"x"}}})).send().await.unwrap().json().await.unwrap();
        assert_eq!(answer["result"]["isError"], false, "{answer}");
        assert!(answer.to_string().contains("memory_search done"));
    }
    let refused = client
        .post(url)
        .header("Authorization", "Bearer wrong-session-token")
        .json(&json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .send()
        .await
        .unwrap();
    assert_eq!(refused.status(), 403);
}

#[tokio::test]
async fn a_sign_in_that_runs_out_while_working_is_renewed_or_shown_as_expired() {
    let b = Bench::new().await;
    b.sign_in().await;
    let search = || Reply::tool_calls(&[("c1", "mcp__memory__memory_search", "{\"query\":\"x\"}")]);
    let mock =
        MockServer::start(vec![search(), Reply::text("1"), search(), Reply::text("2")]).await;
    let session = b.session(&mock).await;
    let result = |n: usize| {
        mock.requests()[n].body["messages"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()["content"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };

    // The access token expires; the refresh token still works.
    b.gaim.lock().unwrap().valid_token = "rotated".into();
    b.turn(&session).await;
    assert!(result(1).contains("memory_search done"), "{}", result(1));
    assert_eq!(
        b.memory(Command::GetMemory).await.state,
        MemoryState::Connected
    );

    // Now the refresh token is dead as well.
    {
        let mut g = b.gaim.lock().unwrap();
        g.valid_token = "rotated-again".into();
        g.refresh_dead = true;
    }
    b.turn(&session).await;
    assert!(result(3).contains("sign in"), "{}", result(3));
    let status = b.memory(Command::GetMemory).await;
    assert_eq!(status.state, MemoryState::Expired);
    assert!(
        !b.prompt(&session)
            .await
            .blocks
            .iter()
            .any(|block| block.id == "memory"),
        "no block while expired"
    );
}

#[tokio::test]
async fn an_older_server_without_the_usage_tool_shows_no_counter_and_no_error() {
    let b = Bench::new().await;
    let status = b.sign_in().await;
    assert_eq!(status.usage, None);
    assert_eq!(status.error, None);
    assert!(!b
        .gaim
        .lock()
        .unwrap()
        .calls
        .contains(&"memory_usage".to_string()));
}

#[tokio::test]
async fn the_counter_is_read_after_connecting_and_after_a_save() {
    let b = Bench::new().await;
    b.gaim.lock().unwrap().usage = Some(json!({
        "plan": "free", "plan_name": "Free", "records_used": 812, "records_limit": 1000,
        "warn_at": 0.8, "over_limit": false, "upgrade_url": "https://gaim.test/upgrade",
        "updated_at": "2026-11-16T12:00:00Z"
    }));
    let status = b.sign_in().await;
    let usage = status.usage.expect("the reading");
    assert_eq!((usage.records_used, usage.records_limit), (812, Some(1000)));
    assert_eq!(usage.plan_name.as_deref(), Some("Free"));
    // Reading the counter never asks.
    assert!(henia_core::memory::READ_TOOLS.contains(&"memory_usage"));

    // A save goes through: the counter is read again and the clients hear of it.
    b.gaim.lock().unwrap().usage.as_mut().unwrap()["records_used"] = json!(813);
    let mut events = b.app.subscribe();
    let save = || Reply::tool_calls(&[("c1", "mcp__memory__memory_save", "{\"content\":\"x\"}")]);
    let mock = MockServer::start(vec![save(), Reply::text("saved")]).await;
    let session = b.session(&mock).await;
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: session.clone(),
            mode: PermissionMode::FullAccess,
        },
    )
    .await;
    b.turn(&session).await;
    let updated = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let Ok((_, Event::MemoryUpdated { memory })) = events.recv().await {
                if memory.usage.as_ref().is_some_and(|u| u.records_used == 813) {
                    return memory;
                }
            }
        }
    })
    .await
    .expect("a new reading after the save");
    assert!(!updated.usage.unwrap().over_limit);
}

#[tokio::test]
async fn a_save_refused_by_the_limit_marks_memory_as_full() {
    let b = Bench::new().await;
    b.gaim.lock().unwrap().usage = Some(
        json!({ "plan_name": "Free", "records_used": 1000, "records_limit": 1000, "over_limit": false }),
    );
    b.sign_in().await;
    b.gaim.lock().unwrap().full = true;
    let save = || Reply::tool_calls(&[("c1", "mcp__memory__memory_save", "{\"content\":\"x\"}")]);
    let mock = MockServer::start(vec![save(), Reply::text("not saved")]).await;
    let session = b.session(&mock).await;
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: session.clone(),
            mode: PermissionMode::FullAccess,
        },
    )
    .await;
    b.turn(&session).await;
    let usage = b
        .memory(Command::GetMemory)
        .await
        .usage
        .expect("the reading");
    assert!(usage.over_limit);
    assert_eq!(
        usage.upgrade_url.as_deref(),
        Some("https://gaim.test/upgrade")
    );
    assert_eq!(
        usage.warn_at, 0.8,
        "the default when the server says nothing"
    );
}
