//! How big one turn's request is, for Henia's own engine (the API body) and for an external
//! CLI agent (the first prompt Henia adds context to, and the list of Henia's tools it gets).
//! Run with `--nocapture` to see the numbers:
//! `cargo test -p henia-core --test request_size -- --nocapture`.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, Event, PermissionMode, ProviderInput, ProviderKind, ResponseData, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tokio::sync::broadcast::Receiver;

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

async fn turn_end(events: &mut Receiver<(String, Event)>, session: &str) -> TurnEnd {
    loop {
        let (id, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("timed out waiting for the turn")
            .unwrap();
        if id != session {
            continue;
        }
        if let Event::TurnFinished { reason, .. } = event {
            return reason;
        }
    }
}

fn open(data: &Path) -> Arc<App> {
    App::open(&DataDir {
        path: data.to_path_buf(),
        portable: true,
    })
    .unwrap()
}

/// Rule files every CLI reads by itself, and one only Henia knows. The user's home is a
/// fake one with a global CLAUDE.md, so the numbers do not depend on the machine.
fn write_rules(project: &Path) {
    static HOME: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
    let home = HOME.get_or_init(|| {
        let home = tempfile::tempdir().unwrap();
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        fs::write(
            home.path().join(".claude").join("CLAUDE.md"),
            "Global: answer briefly. ".repeat(40),
        )
        .unwrap();
        home
    });
    std::env::set_var("HENIA_IMPORT_HOME", home.path());
    let long = "Keep the build green and the tests fast. ".repeat(40);
    for name in ["CLAUDE.md", "AGENTS.md", "GEMINI.md"] {
        fs::write(project.join(name), format!("{name}: {long}")).unwrap();
    }
    fs::write(project.join(".cursorrules"), "Cursor only: use tabs.").unwrap();
}

/// Sizes of one API request: the whole body, the tools and the system message.
struct ApiSize {
    body: usize,
    tools: usize,
    tool_count: usize,
}

fn api_size(body: &Value) -> ApiSize {
    let tools = body["tools"].as_array().cloned().unwrap_or_default();
    ApiSize {
        body: body.to_string().len(),
        tools: Value::Array(tools.clone()).to_string().len(),
        tool_count: tools.len(),
    }
}

#[tokio::test]
async fn api_turn_request_size() {
    let load = json!({ "groups": ["browser", "app", "hardware"] }).to_string();
    let mock = MockServer::start(vec![
        Reply::text("done"),
        Reply::text("done"),
        Reply::tool_calls(&[("c1", "load_tools", &load)]),
        Reply::text("done"),
    ])
    .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_rules(project.path());
    let app = open(data.path());
    let mut events = app.subscribe();
    let provider = ProviderInput {
        id: None,
        name: "Mock".into(),
        kind: ProviderKind::Openrouter,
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
            project_path: project.path().display().to_string(),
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
            provider_id: provider.id,
            model: "anthropic/claude-sonnet-5-5".into(),
        },
    )
    .await;
    for text in ["hello", "again", "use the board"] {
        request(
            &app,
            Command::SendMessage {
                delivery: None,
                session_id: session.clone(),
                text: text.into(),
            },
        )
        .await;
        assert_eq!(turn_end(&mut events, &session).await, TurnEnd::Finished);
    }
    let bodies: Vec<Value> = mock.requests().into_iter().map(|r| r.body).collect();
    let first = api_size(&bodies[0]);
    let second = api_size(&bodies[1]);
    // After load_tools: every group on, as every request was before groups.
    let all = api_size(&bodies[3]);
    println!(
        "API request: body {} bytes, tools {} bytes in {} tools; next turn body {} bytes",
        first.body, first.tools, first.tool_count, second.body
    );
    println!(
        "API request with every group on: body {} bytes, tools {} bytes in {} tools",
        all.body, all.tools, all.tool_count
    );
    assert!(first.tools < all.tools);
    let named = |body: &Value, name: &str| {
        body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == name)
    };
    assert!(!named(&bodies[0], "serial") && named(&bodies[3], "serial"));
    assert!(!named(&bodies[0], "app_open") && named(&bodies[3], "app_open"));
    let names: Vec<&str> = bodies[0]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["function"]["name"].as_str().unwrap())
        .collect();
    println!("API tools: {}", names.join(", "));
    // The system message is the same in both turns: the stable prefix the cache keeps.
    assert_eq!(bodies[0]["messages"][0], bodies[1]["messages"][0]);
}

fn rpc_log(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[tokio::test]
async fn cli_turn_request_size() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    write_rules(project.path());
    let app = open(data.path());
    app.set_bridge_exe(env!("CARGO_BIN_EXE_henia-core").into());
    let mut events = app.subscribe();
    let given = project.path().join("given.json");
    let rpc = project.path().join("rpc.jsonl");
    let agent = CustomAgent {
        id: "claude-mock".into(),
        name: "Mock Claude".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").into(),
        args: vec![
            "--mcp-http".into(),
            "--record".into(),
            given.display().to_string(),
            "--record-rpc".into(),
            rpc.display().to_string(),
        ],
    };
    request(&app, Command::SaveCustomAgent { agent }).await;
    let ResponseData::Session { session } = request(
        &app,
        Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.path().display().to_string(),
            agent_id: Some("claude-mock".into()),
        },
    )
    .await
    else {
        panic!("expected a session")
    };
    let session = session.info.id;
    request(
        &app,
        Command::SetPermissionMode {
            session_id: session.clone(),
            mode: PermissionMode::Ask,
        },
    )
    .await;
    let mut prompts = Vec::new();
    for text in ["hello", "hello"] {
        request(
            &app,
            Command::SendMessage {
                delivery: None,
                session_id: session.clone(),
                text: text.into(),
            },
        )
        .await;
        assert_eq!(turn_end(&mut events, &session).await, TurnEnd::Finished);
        let prompt = rpc_log(&rpc)
            .into_iter()
            .rev()
            .find(|c| c["method"] == "session/prompt")
            .unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap()
            .to_string();
        prompts.push(prompt);
    }
    let given: Value = serde_json::from_str(&fs::read_to_string(&given).unwrap()).unwrap();
    let server = given["mcpServers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "henia")
        .cloned()
        .expect("the henia server");
    let auth = server["headers"][0]["value"].as_str().unwrap().to_string();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let list: Value = client
        .post(server["url"].as_str().unwrap())
        .header("Authorization", auth)
        .json(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    let tools_bytes = Value::Array(tools.clone()).to_string().len();
    println!(
        "CLI first prompt {} bytes, next prompt {} bytes; Henia tools {} bytes in {} tools",
        prompts[0].len(),
        prompts[1].len(),
        tools_bytes,
        tools.len()
    );
    // Claude Code reads CLAUDE.md and the global one itself: they are not sent again.
    assert!(!prompts[0].contains("CLAUDE.md: Keep"));
    assert!(!prompts[0].contains("Global: answer briefly."));
    assert!(prompts[0].contains("AGENTS.md: Keep") && prompts[0].contains("Cursor only"));
    assert!(
        !prompts[1].contains("AGENTS.md: Keep"),
        "the brief goes out once"
    );
}
