//! MCP servers over stdio, Streamable HTTP, SSE and with OAuth, against small local servers.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::StreamExt;
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, McpSecret, McpServer, McpServerInput, McpStatus, McpTransport,
    PermissionDecision, PermissionKind, PermissionMode, ProviderInput, ProviderKind, ResponseData,
    RunTarget, ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

/// The answer of the test servers to one JSON-RPC message.
fn answer(message: &Value) -> Option<Value> {
    let id = message.get("id")?.clone();
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "tools": {} }, "serverInfo": { "name": "web", "version": "1" } })
        }
        "tools/list" => {
            json!({ "tools": [{ "name": "echo", "description": "Repeats", "annotations": { "readOnlyHint": true }, "inputSchema": { "type": "object" } }] })
        }
        "tools/call" => {
            if message["params"]["arguments"]["text"] == "video resource" {
                return Some(json!({ "jsonrpc":"2.0", "id":id, "result": {
                    "content":[{"type":"resource","resource":{"uri":"generated://video", "mimeType":"video/mp4","blob":"AAAAGGZ0eXBtcDQyAAAAAG1wNDJpc29t"}}],
                    "structuredContent":{"mimeType":"video/webm","url":"https://example.org/download?signature=abc"}
                }}));
            }
            json!({ "content": [{ "type": "text", "text": format!("echo: {}", message["params"]["arguments"]["text"].as_str().unwrap_or_default()) }] })
        }
        "resources/list" | "prompts/list" => json!({ "resources": [], "prompts": [] }),
        _ => {
            return Some(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "unknown" } }),
            )
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

#[tokio::test]
async fn api_engine_mcp_video_resources_reach_live_widgets_history_and_chunk_reads() {
    let mut b = Bench::new();
    let http = streamable_server().await;
    let server = b
        .add(
            "Video API",
            McpTransport::Http {
                url: format!("{http}/mcp"),
            },
            vec![],
        )
        .await;
    assert_eq!(server.status, McpStatus::Connected);
    let mock = MockServer::start(vec![
        Reply::tool_calls(&[("v1", "mcp__video_api__echo", r#"{"text":"video resource"}"#)]),
        Reply::text("Done."),
    ])
    .await;
    ok(
        &b.app,
        Command::SaveProvider {
            provider: ProviderInput {
                id: Some("video-p".into()),
                name: "p".into(),
                kind: ProviderKind::OpenaiCompatible,
                base_url: mock.url.clone(),
                api_key: None,
                role: Default::default(),
            },
        },
    )
    .await;
    let project = tempfile::tempdir().unwrap();
    let ResponseData::Session { session } = ok(
        &b.app,
        Command::CreateSession {
            group_id: None,
            parent_id: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "video-p".into(),
                model: "m".into(),
            }),
        },
    )
    .await
    else {
        panic!("session");
    };
    let id = session.info.id;
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: PermissionMode::FullAccess,
        },
    )
    .await;
    ok(
        &b.app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "Make video".into(),
            delivery: None,
        },
    )
    .await;
    b.until(|sid, e| sid == id && matches!(e, Event::TurnFinished { .. }))
        .await;
    let videos = b
        .seen
        .iter()
        .find_map(|(_, e)| match e {
            Event::ToolCallFinished {
                result: ToolResult::Videos { videos, .. },
                is_error: false,
                ..
            } => Some(videos.clone()),
            _ => None,
        })
        .expect("native API video widget");
    assert_eq!(videos.len(), 2);
    assert!(videos
        .iter()
        .any(|v| v.path == "https://example.org/download?signature=abc"));
    let local = videos
        .iter()
        .find(|v| !v.path.starts_with("https:"))
        .unwrap();
    let ResponseData::MediaData { data, mime, .. } = ok(
        &b.app,
        Command::ReadMedia {
            session_id: id.clone(),
            path: local.path.clone(),
            offset: 0,
            length: 262144,
        },
    )
    .await
    else {
        panic!("bytes");
    };
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap(),
        b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom"
    );
    assert_eq!(mime, "video/mp4");
    let ResponseData::Session { session } =
        ok(&b.app, Command::GetSession { session_id: id }).await
    else {
        panic!("history");
    };
    assert!(session.messages.iter().any(|m| matches!(&m.tool_result, Some(ToolResult::Videos { videos: saved,.. }) if saved == &videos)));
    b.app.close().await;
}

async fn serve(router: Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

/// Streamable HTTP: JSON answers, the tool call answered as an event stream, a session id.
async fn streamable_server() -> String {
    async fn handle(headers: HeaderMap, Json(message): Json<Value>) -> Response {
        let initialize = message["method"] == "initialize";
        if !initialize && headers.get("mcp-session-id").and_then(|v| v.to_str().ok()) != Some("s-1")
        {
            return (StatusCode::BAD_REQUEST, "missing session").into_response();
        }
        let Some(reply) = answer(&message) else {
            return StatusCode::ACCEPTED.into_response();
        };
        let mut response = if message["method"] == "tools/call" {
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from(format!(
                    ": warming up\n\nevent: message\ndata: {reply}\n\n"
                )))
                .unwrap()
        } else {
            Json(reply).into_response()
        };
        if initialize {
            response
                .headers_mut()
                .insert("mcp-session-id", "s-1".parse().unwrap());
        }
        response
    }
    serve(Router::new().route("/mcp", post(handle))).await
}

/// The older SSE transport: answers come on the GET stream.
async fn sse_server() -> String {
    tracked_sse_server().await.0
}

type SseOutbox = Arc<Mutex<Option<tokio::sync::mpsc::UnboundedSender<String>>>>;

async fn tracked_sse_server() -> (String, SseOutbox) {
    async fn stream(State(outbox): State<SseOutbox>) -> Response {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        *outbox.lock().unwrap() = Some(tx);
        let first = futures_util::stream::once(async {
            Ok::<_, std::io::Error>("event: endpoint\ndata: /messages?session=1\n\n".to_string())
        });
        let rest = futures_util::stream::unfold(rx, |mut rx| async move {
            let message = rx.recv().await?;
            Some((Ok(format!("event: message\ndata: {message}\n\n")), rx))
        });
        Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(first.chain(rest)))
            .unwrap()
    }
    async fn message(State(outbox): State<SseOutbox>, Json(message): Json<Value>) -> StatusCode {
        if let (Some(reply), Some(tx)) = (answer(&message), outbox.lock().unwrap().clone()) {
            let _ = tx.send(reply.to_string());
        }
        StatusCode::ACCEPTED
    }
    let outbox: SseOutbox = Arc::default();
    let url = serve(
        Router::new()
            .route("/sse", get(stream))
            .route("/messages", post(message))
            .with_state(outbox.clone()),
    )
    .await;
    (url, outbox)
}

#[derive(Default)]
struct Auth {
    base: String,
    challenge: String,
    valid_token: String,
    refreshed: bool,
    /// Who the sign-in answer says it is from, when not the server itself.
    another_issuer: Option<String>,
}

/// An MCP server behind OAuth with discovery, registration, PKCE and refresh.
async fn oauth_server() -> (String, Arc<Mutex<Auth>>) {
    type S = Arc<Mutex<Auth>>;
    async fn resource(State(s): State<S>) -> Json<Value> {
        let base = s.lock().unwrap().base.clone();
        Json(json!({ "resource": format!("{base}/mcp"), "authorization_servers": [base] }))
    }
    async fn metadata(State(s): State<S>) -> Json<Value> {
        let base = s.lock().unwrap().base.clone();
        Json(json!({
            "issuer": base, "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"), "registration_endpoint": format!("{base}/register"),
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true
        }))
    }
    async fn register(Json(body): Json<Value>) -> Json<Value> {
        assert_eq!(body["token_endpoint_auth_method"], "none");
        assert_eq!(body["application_type"], "native");
        Json(json!({ "client_id": "henia-client" }))
    }
    async fn authorize(State(s): State<S>, Query(q): Query<HashMap<String, String>>) -> Redirect {
        assert_eq!(q["client_id"], "henia-client");
        assert_eq!(q["code_challenge_method"], "S256");
        let mut auth = s.lock().unwrap();
        auth.challenge = q["code_challenge"].clone();
        let issuer = auth.another_issuer.as_ref().unwrap_or(&auth.base);
        Redirect::to(&format!(
            "{}?code=the-code&state={}&iss={issuer}",
            q["redirect_uri"], q["state"]
        ))
    }
    async fn token(State(s): State<S>, body: String) -> Response {
        let form: HashMap<String, String> = reqwest::Url::parse(&format!("http://x/?{body}"))
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect();
        let mut auth = s.lock().unwrap();
        match form["grant_type"].as_str() {
            "authorization_code" => {
                let verifier = &form["code_verifier"];
                let digest = Sha256::digest(verifier.as_bytes());
                let challenge = base64url(&digest);
                if form["code"] != "the-code" || challenge != auth.challenge {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "error": "invalid_grant" })),
                    )
                        .into_response();
                }
                auth.valid_token = "access-1".into();
                Json(json!({ "access_token": "access-1", "refresh_token": "refresh-1", "token_type": "Bearer" })).into_response()
            }
            "refresh_token" if form["refresh_token"] == "refresh-1" => {
                auth.valid_token = "access-2".into();
                auth.refreshed = true;
                Json(json!({ "access_token": "access-2", "token_type": "Bearer" })).into_response()
            }
            _ => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant" })),
            )
                .into_response(),
        }
    }
    async fn mcp(State(s): State<S>, headers: HeaderMap, Json(message): Json<Value>) -> Response {
        let valid = format!("Bearer {}", s.lock().unwrap().valid_token);
        let given = headers
            .get("authorization")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        if s.lock().unwrap().valid_token.is_empty() || given != valid {
            let base = s.lock().unwrap().base.clone();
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
        match answer(&message) {
            Some(reply) => Json(reply).into_response(),
            None => StatusCode::ACCEPTED.into_response(),
        }
    }
    let state: S = Arc::default();
    let router = Router::new()
        .route("/.well-known/oauth-protected-resource", get(resource))
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/register", post(register))
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .route("/mcp", post(mcp))
        .with_state(state.clone());
    let base = serve(router).await;
    state.lock().unwrap().base = base.clone();
    (base, state)
}

fn base64url(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..=chunk.len() {
            out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    out
}

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    _data: TempDir,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn mock_mcp() -> String {
    env!("CARGO_BIN_EXE_mock_mcp").to_string()
}

impl Bench {
    fn new() -> Self {
        std::env::set_var("HENIA_NO_BROWSER", "1");
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        Self {
            app,
            events,
            seen: Vec::new(),
            _data: data,
        }
    }

    async fn add(&self, name: &str, transport: McpTransport, secrets: Vec<McpSecret>) -> McpServer {
        let input = McpServerInput {
            id: None,
            name: name.into(),
            enabled: true,
            transport,
            secrets,
        };
        match ok(&self.app, Command::SaveMcpServer { server: input }).await {
            ResponseData::McpServer { server } => server,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn until(&mut self, wanted: impl Fn(&str, &Event) -> bool) -> Event {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                .await
                .expect("timed out")
                .unwrap();
            self.seen.push((id.clone(), event.clone()));
            if wanted(&id, &event) {
                return event;
            }
        }
    }
}

#[tokio::test]
async fn closing_app_releases_mcp_process_budget_and_event_stream() {
    let b = Bench::new();
    let stdio = b
        .add(
            "close-owned-mcp",
            McpTransport::Stdio {
                command: mock_mcp(),
                args: vec![],
                cwd: None,
            },
            vec![],
        )
        .await;
    assert_eq!(stdio.status, McpStatus::Connected);
    let (url, outbox) = tracked_sse_server().await;
    let sse = b
        .add(
            "close-owned-sse",
            McpTransport::Sse {
                url: format!("{url}/sse"),
            },
            vec![],
        )
        .await;
    assert_eq!(sse.status, McpStatus::Connected);
    assert!(!outbox.lock().unwrap().as_ref().unwrap().is_closed());
    tokio::time::timeout(Duration::from_secs(5), b.app.close())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !outbox.lock().unwrap().as_ref().unwrap().is_closed() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let ResponseData::Processes {
        processes,
        system_load,
    } = ok(&b.app, Command::ListProcesses).await
    else {
        panic!("processes")
    };
    assert!(!processes.iter().any(|p| p.label == "close-owned-mcp"));
    assert_eq!(system_load.unwrap().reserved_memory_bytes, 0);
    let ResponseData::McpServer { server } = ok(
        &b.app,
        Command::ReconnectMcpServer {
            server_id: stdio.id,
        },
    )
    .await
    else {
        panic!("server")
    };
    assert_ne!(server.status, McpStatus::Connected);
}

#[tokio::test]
async fn resource_mcp_stdio_connect_disconnect_and_init_error_keep_one_shared_lease() {
    let b = Bench::new();
    for init_error in [false, true] {
        let server = b
            .add(
                "resource-mcp-owned",
                McpTransport::Stdio {
                    command: mock_mcp(),
                    args: if init_error {
                        vec!["--init-error".into()]
                    } else {
                        vec![]
                    },
                    cwd: None,
                },
                vec![],
            )
            .await;
        let ResponseData::Processes {
            processes,
            system_load,
        } = ok(&b.app, Command::ListProcesses).await
        else {
            panic!("processes")
        };
        let load = system_load.unwrap();
        if init_error {
            assert_eq!(server.status, McpStatus::Failed);
            assert_eq!(load.reserved_memory_bytes, 0);
            assert!(!processes.iter().any(|p| p.label == "resource-mcp-owned"));
        } else {
            assert_eq!(server.status, McpStatus::Connected, "{:?}", server.error);
            assert!(processes.iter().any(|p| p.label == "resource-mcp-owned"));
            assert!(load.reserved_memory_bytes > 0);
            assert_eq!(
                load.active_work, 0,
                "resident MCP must release its startup CPU slot"
            );
        }
        ok(
            &b.app,
            Command::DeleteMcpServer {
                server_id: server.id,
            },
        )
        .await;
        let ResponseData::Processes {
            processes,
            system_load,
        } = ok(&b.app, Command::ListProcesses).await
        else {
            panic!("processes")
        };
        assert_eq!(system_load.unwrap().reserved_memory_bytes, 0);
        assert!(!processes.iter().any(|p| p.label == "resource-mcp-owned"));
    }
}

#[tokio::test]
async fn stdio_server_tools_resources_prompts_and_secrets() {
    let b = Bench::new();
    let secret = "very-secret-value-123";
    let server = b
        .add(
            "Mock Tools",
            McpTransport::Stdio {
                command: mock_mcp(),
                args: vec![],
                cwd: None,
            },
            vec![McpSecret {
                name: "MOCK_TOKEN".into(),
                value: Some(secret.into()),
            }],
        )
        .await;
    assert_eq!(server.status, McpStatus::Connected, "{:?}", server.error);
    assert_eq!((server.tools, server.resources, server.prompts), (3, 1, 1));
    assert_eq!(server.secret_names, ["MOCK_TOKEN"]);

    let ResponseData::McpTools { tools } = ok(
        &b.app,
        Command::ListMcpTools {
            server_id: server.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    let echo = tools.iter().find(|t| t.name == "echo").unwrap();
    assert_eq!(echo.full_name, "mcp__mock_tools__echo");
    assert!(echo.read_only);
    let ResponseData::McpText { text } = ok(
        &b.app,
        Command::ReadMcpResource {
            server_id: server.id.clone(),
            uri: "mock://readme".into(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(text, "The readme text.");
    let get = Command::GetMcpPrompt {
        server_id: server.id.clone(),
        name: "review".into(),
        arguments: vec![("file".into(), "a.rs".into())],
    };
    let ResponseData::McpText { text } = ok(&b.app, get).await else {
        panic!()
    };
    assert_eq!(text, "Please review a.rs.");

    // The secret reaches the server and nothing else.
    let listed = serde_json::to_string(&ok(&b.app, Command::ListMcpServers).await).unwrap();
    assert!(!listed.contains(secret));
    let stored = std::fs::read_to_string(b._data.path().join("henia.db")).unwrap_or_default();
    assert!(!stored.contains(secret), "the database holds no secret");

    // A server that cannot start says why; a disabled one stays off.
    let broken = b
        .add(
            "Broken",
            McpTransport::Stdio {
                command: "no-such-mcp-server".into(),
                args: vec![],
                cwd: None,
            },
            vec![],
        )
        .await;
    assert_eq!(broken.status, McpStatus::Failed);
    assert!(broken.error.unwrap().contains("was not found"));
    let mut off = McpServerInput {
        id: Some(server.id.clone()),
        name: "Mock Tools".into(),
        enabled: false,
        transport: server.transport.clone(),
        secrets: vec![McpSecret {
            name: "MOCK_TOKEN".into(),
            value: None,
        }],
    };
    let ResponseData::McpServer { server: disabled } = ok(
        &b.app,
        Command::SaveMcpServer {
            server: off.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(disabled.status, McpStatus::Disabled);
    off.enabled = true;
    ok(&b.app, Command::SaveMcpServer { server: off }).await;
}

#[tokio::test]
async fn streamable_http_and_sse_transports() {
    let b = Bench::new();
    let http = streamable_server().await;
    let server = b
        .add(
            "Web",
            McpTransport::Http {
                url: format!("{http}/mcp"),
            },
            vec![],
        )
        .await;
    assert_eq!(server.status, McpStatus::Connected, "{:?}", server.error);
    let sse = sse_server().await;
    let old = b
        .add(
            "Old",
            McpTransport::Sse {
                url: format!("{sse}/sse"),
            },
            vec![],
        )
        .await;
    assert_eq!(old.status, McpStatus::Connected, "{:?}", old.error);
    assert_eq!((server.tools, old.tools), (1, 1));
}

#[tokio::test]
async fn oauth_sign_in_and_token_refresh() {
    let mut b = Bench::new();
    let (base, auth) = oauth_server().await;
    let server = b
        .add(
            "Secured",
            McpTransport::Http {
                url: format!("{base}/mcp"),
            },
            vec![],
        )
        .await;
    assert_eq!(server.status, McpStatus::NeedsLogin);
    assert!(server.oauth && !server.signed_in);

    let ResponseData::McpLoginStarted { url } = ok(
        &b.app,
        Command::McpLogin {
            server_id: server.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    // The "browser": follows the sign-in page's redirect to Henia's local address.
    let page = reqwest::get(&url).await.unwrap().text().await.unwrap();
    assert!(page.contains("signed in"));
    let Event::McpServerUpdated { server: updated } = b
        .until(|_, e| matches!(e, Event::McpServerUpdated { server } if server.status == McpStatus::Connected))
        .await
    else {
        unreachable!()
    };
    assert!(updated.signed_in);
    assert_eq!(updated.tools, 1);
    let events = serde_json::to_string(&b.seen).unwrap();
    assert!(
        !events.contains("access-1") && !events.contains("refresh-1"),
        "tokens never travel in events"
    );

    // The access token expires: the next connection renews it with the refresh token.
    auth.lock().unwrap().valid_token = "revoked".into();
    let ResponseData::McpServer { server: again } = ok(
        &b.app,
        Command::ReconnectMcpServer {
            server_id: server.id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(auth.lock().unwrap().refreshed, "the refresh token was used");
    assert_eq!(again.status, McpStatus::Connected, "{:?}", again.error);
}

#[tokio::test]
async fn mcp_tools_follow_permissions() {
    let mut b = Bench::new();
    let server = b
        .add(
            "Mock",
            McpTransport::Stdio {
                command: mock_mcp(),
                args: vec![],
                cwd: None,
            },
            vec![McpSecret {
                name: "MOCK_TOKEN".into(),
                value: Some("t0k3n".into()),
            }],
        )
        .await;
    assert_eq!(server.status, McpStatus::Connected);
    let mock = MockServer::start(vec![
        Reply::tool_calls(&[("c1", "mcp__mock__echo", r#"{"text":"hi"}"#)]),
        Reply::tool_calls(&[("c2", "mcp__mock__note", r#"{"text":"one"}"#)]),
        Reply::tool_calls(&[("c3", "mcp__mock__note", r#"{"text":"two"}"#)]),
        Reply::tool_calls(&[("c4", "mcp__mock__token", "{}")]),
        Reply::text("Done."),
    ])
    .await;
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "p".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: mock.url.clone(),
        api_key: None,
        role: Default::default(),
    };
    ok(&b.app, Command::SaveProvider { provider }).await;
    let project = tempfile::tempdir().unwrap();
    let create = Command::CreateSession {
        group_id: None,
        project_path: project.path().to_string_lossy().into_owned(),
        agent_id: None,
        parent_id: None,
        target: Some(RunTarget::Henia {
            provider_id: "p".into(),
            model: "m".into(),
        }),
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!()
    };
    let id = session.info.id;
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: PermissionMode::Ask,
        },
    )
    .await;
    ok(
        &b.app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "Use the tools".into(),
            delivery: None,
        },
    )
    .await;

    // A server's "read-only" hint grants nothing: each tool asks until always is chosen.
    let mut asked = Vec::new();
    loop {
        let event = b
            .until(|sid, e| {
                matches!(e, Event::PermissionRequested { .. })
                    || (sid == id && matches!(e, Event::TurnFinished { .. }))
            })
            .await;
        let Event::PermissionRequested { request } = event else {
            break;
        };
        assert_eq!(request.kind, PermissionKind::Tool);
        assert!(request.can_always);
        asked.push(request.tool.clone());
        ok(
            &b.app,
            Command::ResolvePermission {
                session_id: id.clone(),
                request_id: request.request_id,
                decision: PermissionDecision::AllowAlways { prefix: None },
            },
        )
        .await;
    }
    // The second note call is covered by the rule for that tool of that server.
    assert_eq!(
        asked,
        ["mcp__mock__echo", "mcp__mock__note", "mcp__mock__token"]
    );

    let results: Vec<String> = b
        .seen
        .iter()
        .filter_map(|(_, e)| match e {
            Event::ToolCallFinished {
                result: ToolResult::Text { text },
                is_error: false,
                ..
            } => Some(text.clone()),
            _ => None,
        })
        .collect();
    // The secret reached the server as its environment.
    assert_eq!(
        results,
        ["echo: hi", "noted: one", "noted: two", "token set"],
        "synthetic MCP events: {:#?}",
        b.seen
    );

    let tools = mock.requests()[0].body["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["function"]["name"].as_str().unwrap().starts_with("mcp__"))
        .count();
    assert_eq!(tools, 3, "the model sees the server's tools");
}

#[tokio::test]
async fn a_sign_in_answer_of_another_server_is_refused() {
    let mut b = Bench::new();
    let (base, auth) = oauth_server().await;
    auth.lock().unwrap().another_issuer = Some("https://attacker.example".into());
    let url = format!("{base}/mcp");
    let server = b.add("Secured", McpTransport::Http { url }, vec![]).await;
    let login = Command::McpLogin {
        server_id: server.id.clone(),
    };
    let ResponseData::McpLoginStarted { url } = ok(&b.app, login).await else {
        panic!()
    };
    reqwest::get(&url).await.unwrap();
    let refused = |e: &Event| matches!(e, Event::McpServerUpdated { server } if server.error.as_deref().is_some_and(|e| e.contains("came from another server")));
    b.until(|_, e| refused(e)).await;
    assert!(
        auth.lock().unwrap().valid_token.is_empty(),
        "the code was not used"
    );
}

/// Servers of both eras over stdio, each found out by itself.
#[tokio::test]
async fn stdio_servers_of_both_protocols_connect() {
    let b = Bench::new();
    for flag in ["--modern", "--exits", "--silent"] {
        let transport = McpTransport::Stdio {
            command: mock_mcp(),
            args: vec![flag.into()],
            cwd: None,
        };
        let server = b.add(flag, transport, vec![]).await;
        assert_eq!(
            server.status,
            McpStatus::Connected,
            "{flag}: {:?}",
            server.error
        );
        assert_eq!((server.tools, server.resources, server.prompts), (3, 1, 1));
        let read = Command::ReadMcpResource {
            server_id: server.id,
            uri: "mock://readme".into(),
        };
        let ResponseData::McpText { text } = ok(&b.app, read).await else {
            panic!()
        };
        assert_eq!(text, "The readme text.");
    }
}

/// A server of `2026-07-28` over HTTP: no handshake, no session, headers that must match.
async fn modern_server(supported: &'static str) -> (String, Arc<Mutex<Vec<Value>>>) {
    type S = (&'static str, Arc<Mutex<Vec<Value>>>);
    async fn handle(
        State((supported, seen)): State<S>,
        headers: HeaderMap,
        Json(message): Json<Value>,
    ) -> Response {
        seen.lock().unwrap().push(message.clone());
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        let refuse = |code: i64, data: Value| {
            let error = json!({ "code": code, "message": "refused", "data": data });
            let body = json!({ "jsonrpc": "2.0", "id": message["id"], "error": error });
            (StatusCode::BAD_REQUEST, Json(body)).into_response()
        };
        let params = &message["params"];
        let version = &params["_meta"]["io.modelcontextprotocol/protocolVersion"];
        if header("mcp-protocol-version") != version.as_str()
            || header("mcp-method") != message["method"].as_str()
            || header("mcp-name") != params["name"].as_str()
            || header("mcp-session-id").is_some()
        {
            return refuse(-32020, Value::Null);
        }
        if version != supported {
            return refuse(
                -32022,
                json!({ "supported": [supported], "requested": version }),
            );
        }
        let result = match message["method"].as_str().unwrap() {
            "server/discover" => {
                json!({ "supportedVersions": [supported], "capabilities": { "tools": {} } })
            }
            "tools/list" => json!({ "tools": [
                { "name": "query", "inputSchema": { "type": "object", "properties": {
                    "region": { "type": "string", "x-mcp-header": "Region" } } } },
                { "name": "broken", "inputSchema": { "type": "object", "properties": {
                    "region": { "type": "string", "x-mcp-header": "not a name" } } } }
            ] }),
            "tools/call" if params["requestState"].is_null() => {
                json!({ "resultType": "input_required", "requestState": "again" })
            }
            "tools/call" => {
                assert_eq!(params["requestState"], "again");
                assert_eq!(params["arguments"]["region"], "\u{442}\u{443}\u{442}");
                let region = header("mcp-param-region").unwrap_or("none");
                json!({ "content": [{ "type": "text", "text": format!("region {region}") }] })
            }
            _ => json!({ "resources": [], "prompts": [] }),
        };
        let mut result = result;
        if result["resultType"].is_null() {
            result["resultType"] = json!("complete");
        }
        Json(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result })).into_response()
    }
    let seen = Arc::<Mutex<Vec<Value>>>::default();
    let router = Router::new()
        .route("/mcp", post(handle))
        .with_state((supported, seen.clone()));
    (serve(router).await, seen)
}

#[tokio::test]
async fn a_server_without_a_handshake_gets_everything_with_each_request() {
    let mut b = Bench::new();
    let (http, seen) = modern_server("2026-07-28").await;
    let url = format!("{http}/mcp");
    let server = b.add("New", McpTransport::Http { url }, vec![]).await;
    assert_eq!(server.status, McpStatus::Connected, "{:?}", server.error);
    assert_eq!(server.tools, 1, "the tool with a broken header is left out");

    let mock = MockServer::start(vec![
        Reply::tool_calls(&[(
            "q1",
            "mcp__new__query",
            "{\"region\":\"\u{442}\u{443}\u{442}\"}",
        )]),
        Reply::text("Done."),
    ])
    .await;
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "p".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: mock.url.clone(),
        api_key: None,
        role: Default::default(),
    };
    ok(&b.app, Command::SaveProvider { provider }).await;
    let project = tempfile::tempdir().unwrap();
    let create = Command::CreateSession {
        group_id: None,
        parent_id: None,
        project_path: project.path().display().to_string(),
        agent_id: None,
        target: Some(RunTarget::Henia {
            provider_id: "p".into(),
            model: "m".into(),
        }),
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!("session")
    };
    let session_id = session.info.id;
    let mode = Command::SetPermissionMode {
        session_id: session_id.clone(),
        mode: PermissionMode::FullAccess,
    };
    ok(&b.app, mode).await;
    let send = Command::SendMessage {
        session_id,
        text: "query".into(),
        delivery: None,
    };
    ok(&b.app, send).await;
    let Event::ToolCallFinished {
        result, is_error, ..
    } = b
        .until(|_, e| matches!(e, Event::ToolCallFinished { .. }))
        .await
    else {
        unreachable!()
    };
    assert!(!is_error, "{result:?}");
    assert_eq!(
        result,
        ToolResult::Text {
            text: "region =?base64?0YLRg9GC?=".into()
        }
    );
    let seen = seen.lock().unwrap();
    assert!(seen.iter().all(|m| m["method"] != "initialize"));
    assert!(seen
        .iter()
        .all(|m| m["params"]["_meta"]["io.modelcontextprotocol/clientInfo"]["name"] == "henia"));
}

#[tokio::test]
async fn a_server_of_an_unknown_version_says_which() {
    let b = Bench::new();
    let (http, _) = modern_server("2031-01-01").await;
    let url = format!("{http}/mcp");
    let server = b.add("Future", McpTransport::Http { url }, vec![]).await;
    assert_eq!(server.status, McpStatus::Failed);
    let error = server.error.unwrap();
    assert!(error.contains("2031-01-01"), "{error}");
}
