//! Usage data: nothing without consent, only what `telemetry/schema.json` lists, nothing
//! private, and never in the agent's way. Against a local stand-in for the server.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use henia_core::data::DataDir;
use henia_core::telemetry::{self, Event};
use henia_core::App;
use henia_protocol::{
    Command, Event as CoreEvent, McpServerInput, McpTransport, PermissionDecision, PermissionMode,
    ProviderInput, ProviderKind, ResponseData, RunTarget, TelemetryConsent, TelemetryContext,
    TelemetryStatus, TelemetryValue,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::Value;
use tempfile::TempDir;

/// The stand-in server: keeps every body and answers with the status it is given.
#[derive(Clone, Default)]
struct Collector {
    bodies: Arc<Mutex<Vec<String>>>,
    status: Arc<Mutex<u16>>,
}

impl Collector {
    async fn start() -> (String, Self) {
        let collector = Self::default();
        *collector.status.lock().unwrap() = 202;
        async fn take(State(c): State<Collector>, body: String) -> StatusCode {
            c.bodies.lock().unwrap().push(body);
            StatusCode::from_u16(*c.status.lock().unwrap()).unwrap()
        }
        let router = Router::new()
            .route("/v1/telemetry", post(take))
            .with_state(collector.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (url, collector)
    }

    fn bodies(&self) -> Vec<String> {
        self.bodies.lock().unwrap().clone()
    }
}

/// An address where nothing listens.
fn closed_address() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    url
}

struct Bench {
    app: Arc<App>,
    data: TempDir,
    project: TempDir,
}

impl Bench {
    fn new(base: String) -> Self {
        std::env::set_var("HENIA_NO_BROWSER", "1");
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        app.telemetry().set_base(&base);
        Self {
            app,
            data,
            project: tempfile::tempdir().unwrap(),
        }
    }

    async fn ok(&self, command: Command) -> ResponseData {
        self.app.handle(command).await.expect("command failed")
    }

    async fn status(&self) -> TelemetryStatus {
        match self.ok(Command::GetTelemetry).await {
            ResponseData::Telemetry { telemetry } => telemetry,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn consent(&self, consent: TelemetryConsent) -> TelemetryStatus {
        match self.ok(Command::SetTelemetryConsent { consent }).await {
            ResponseData::Telemetry { telemetry } => telemetry,
            other => panic!("unexpected {other:?}"),
        }
    }

    /// A session on a provider at an address of the user's own, in ask mode.
    async fn session(&self, mock: &MockServer) -> String {
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "My provider".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: Some("sk-marker-key-7731".into()),
            role: Default::default(),
        };
        self.ok(Command::SaveProvider { provider }).await;
        let create = Command::CreateSession {
            group_id: None,
            project_path: self.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "marker-model-x".into(),
            }),
        };
        let ResponseData::Session { session } = self.ok(create).await else {
            panic!()
        };
        session.info.id
    }

    /// Sends a message and answers every permission question with "once" until the turn ends.
    async fn turn(&self, session_id: &str, text: &str) {
        let mut events = self.app.subscribe();
        self.ok(Command::SendMessage {
            session_id: session_id.into(),
            text: text.into(),
            delivery: None,
        })
        .await;
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("timed out")
                .unwrap();
            match event {
                CoreEvent::PermissionRequested { request } if id == session_id => {
                    self.ok(Command::ResolvePermission {
                        session_id: session_id.into(),
                        request_id: request.request_id,
                        decision: PermissionDecision::AllowOnce,
                    })
                    .await;
                }
                CoreEvent::TurnFinished { .. } if id == session_id => return,
                _ => {}
            }
        }
    }

    /// Every byte of every file in the data folder, as text.
    fn all_files(&self) -> String {
        fn walk(dir: &Path, out: &mut String) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, out);
                } else if let Ok(bytes) = std::fs::read(&path) {
                    out.push_str(&String::from_utf8_lossy(&bytes));
                }
            }
        }
        let mut out = String::new();
        walk(self.data.path(), &mut out);
        out
    }

    fn queue_file(&self) -> std::path::PathBuf {
        self.data.path().join("telemetry.json")
    }
}

/// A scenario that touches most events: a session, a turn with tools, a permission, a
/// feature, events from the UI.
async fn scenario(b: &Bench, marks: &Marks) -> MockServer {
    let command = format!("echo {}", marks.command);
    let mock = MockServer::start(vec![
        Reply::tool_calls(&[(
            "c1",
            "write_file",
            &serde_json::json!({ "path": marks.file, "content": marks.prompt }).to_string(),
        )]),
        Reply::tool_calls(&[(
            "c2",
            "shell",
            &serde_json::json!({ "command": command }).to_string(),
        )]),
        Reply::text("Done."),
    ])
    .await;
    let session = b.session(&mock).await;
    b.ok(Command::SetPermissionMode {
        session_id: session.clone(),
        mode: PermissionMode::Ask,
    })
    .await;
    b.turn(&session, &format!("Please write {}", marks.prompt))
        .await;
    let server = McpServerInput {
        id: None,
        name: marks.mcp_name.clone(),
        enabled: true,
        transport: McpTransport::Http {
            url: marks.mcp_url.clone(),
        },
        secrets: vec![],
    };
    let _ = b.app.handle(Command::SaveMcpServer { server }).await;
    b.ok(Command::SetTelemetryContext {
        context: TelemetryContext {
            locale: Some("en".into()),
            channel: Some("stable".into()),
            theme: Some("dark".into()),
            close_to_tray: Some(true),
            auto_update: Some(true),
        },
    })
    .await;
    for (name, props) in [
        (
            "onboarding_step",
            vec![
                ("step".to_string(), TelemetryValue::Text("privacy".into())),
                ("action".to_string(), TelemetryValue::Text("shown".into())),
            ],
        ),
        (
            "app_start",
            vec![("cold_start_ms".to_string(), TelemetryValue::Int(812))],
        ),
        (
            "update",
            vec![
                ("step".to_string(), TelemetryValue::Text("found".into())),
                ("from".to_string(), TelemetryValue::Text("0.1.0".into())),
                ("to".to_string(), TelemetryValue::Text("0.2.0".into())),
            ],
        ),
        // Not from the schema, or not the UI's to report: dropped.
        (
            "error",
            vec![
                ("area".to_string(), TelemetryValue::Text("ui".into())),
                ("code".to_string(), TelemetryValue::Text(marks.file.clone())),
            ],
        ),
        ("my_own_event", vec![]),
    ] {
        b.ok(Command::RecordTelemetryEvent {
            name: name.into(),
            props,
        })
        .await;
    }
    mock
}

struct Marks {
    prompt: String,
    file: String,
    command: String,
    mcp_name: String,
    mcp_url: String,
}

impl Marks {
    fn new() -> Self {
        Self {
            prompt: "PROMPT-MARK-5521".into(),
            file: "FILE-MARK-9034.txt".into(),
            command: "COMMAND-MARK-4410".into(),
            mcp_name: "MCPNAME-MARK-2207".into(),
            mcp_url: format!("{}/mcp-url-mark-8812", closed_address()),
        }
    }
}

#[tokio::test]
async fn nothing_is_recorded_or_sent_without_consent() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    let marks = Marks::new();
    for consent in [None, Some(TelemetryConsent::Off)] {
        if let Some(consent) = consent {
            b.consent(consent).await;
        }
        scenario(&b, &marks).await;
        b.app.flush_telemetry().await;
        b.app.close().await;
        let status = b.status().await;
        assert_eq!(status.install_id, None, "no id without a yes");
        assert_eq!(status.decided_at.is_some(), consent.is_some());
        assert_eq!(status.pending, 0);
        assert!(!b.queue_file().exists(), "nothing on disk");
        assert!(collector.bodies().is_empty(), "not one request");
    }
    let ResponseData::TelemetrySent { sent } = b.ok(Command::GetTelemetrySent).await else {
        panic!()
    };
    assert!(sent.pending.is_empty() && sent.batches.is_empty());
}

#[tokio::test]
async fn saying_no_after_yes_deletes_the_queue_and_the_id() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    let on = b.consent(TelemetryConsent::On).await;
    let id = on.install_id.clone().expect("an id with a yes");
    assert!(on.decided_at.is_some());
    assert_eq!(uuid::Uuid::parse_str(&id).unwrap().get_version_num(), 4);
    scenario(&b, &Marks::new()).await;
    b.app.flush_telemetry().await;
    scenario(&b, &Marks::new()).await;
    assert!(b.status().await.pending > 0);
    assert!(!collector.bodies().is_empty());

    let off = b.consent(TelemetryConsent::Off).await;
    assert_eq!((off.install_id, off.pending), (None, 0));
    assert!(!b.queue_file().exists());
    assert!(
        !b.all_files().contains(&id),
        "the id is nowhere in the data folder"
    );
    let sent_before = collector.bodies().len();
    scenario(&b, &Marks::new()).await;
    b.app.flush_telemetry().await;
    assert_eq!(
        collector.bodies().len(),
        sent_before,
        "nothing more is sent"
    );

    // The choice survives a restart.
    let again = App::open(&DataDir {
        path: b.data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let ResponseData::Telemetry { telemetry } = again.handle(Command::GetTelemetry).await.unwrap()
    else {
        panic!()
    };
    assert_eq!(telemetry.consent, TelemetryConsent::Off);
}

#[tokio::test]
async fn every_sent_body_follows_the_schema() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    b.consent(TelemetryConsent::On).await;
    scenario(&b, &Marks::new()).await;
    b.app.close().await;
    let schema: Value = serde_json::from_str(
        &std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../telemetry/schema.json"),
        )
        .unwrap(),
    )
    .unwrap();
    let bodies = collector.bodies();
    assert!(!bodies.is_empty());
    let mut names = Vec::new();
    for body in &bodies {
        assert!(body.len() <= schema["limits"]["max_bytes"].as_u64().unwrap() as usize);
        let body: Value = serde_json::from_str(body).unwrap();
        check_body(&schema, &body);
        for event in body["events"].as_array().unwrap() {
            names.push(event["name"].as_str().unwrap().to_string());
        }
    }
    for expected in [
        "session_new",
        "turn_done",
        "tool_use",
        "permission",
        "settings_daily",
        "onboarding_step",
        "app_start",
        "update",
        "app_session",
        "feature",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} in {names:?}"
        );
    }
    assert!(!names.iter().any(|n| n == "my_own_event"));

    // Every event the core can make is in the schema and checks out.
    let all = [
        Event::AppStart {
            cold_start_ms: 2_000_000_000,
        },
        Event::Error {
            area: telemetry::Area::Provider,
            code: telemetry::Code::http(429),
        },
        Event::OnboardingDone {
            seconds: 30,
            path_cli: true,
            path_api: false,
            imported_mcp: 2,
            imported_skills: 0,
            memory: true,
        },
    ];
    for event in all {
        let wire = event.wire(1);
        check_event(&schema, &wire);
        assert!(wire["props"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| v.as_u64().is_none_or(|n| n <= 1_000_000_000)));
    }
    // The log of what was sent holds exactly those bodies.
    let ResponseData::TelemetrySent { sent } = b.ok(Command::GetTelemetrySent).await else {
        panic!()
    };
    let logged: Vec<&String> = sent.batches.iter().rev().map(|batch| &batch.body).collect();
    assert_eq!(logged, bodies.iter().collect::<Vec<_>>());
    let ResponseData::TelemetrySchema { schema: text } = b.ok(Command::GetTelemetrySchema).await
    else {
        panic!()
    };
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), schema);
}

#[tokio::test]
async fn nothing_private_is_ever_sent() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    b.consent(TelemetryConsent::On).await;
    let marks = Marks::new();
    let mock = scenario(&b, &marks).await;
    b.app.close().await;
    let bodies = collector.bodies().join("\n");
    assert!(bodies.contains("turn_done"));
    let port = mock
        .url
        .rsplit(':')
        .next()
        .unwrap()
        .trim_end_matches('/')
        .to_string();
    for secret in [
        marks.prompt.as_str(),
        marks.file.as_str(),
        "FILE-MARK",
        marks.command.as_str(),
        marks.mcp_name.as_str(),
        "mcp-url-mark",
        mock.url.as_str(),
        port.as_str(),
        "marker-model-x",
        "sk-marker-key",
        "My provider",
        b.project.path().to_string_lossy().as_ref(),
        b.data.path().to_string_lossy().as_ref(),
    ] {
        assert!(!bodies.contains(secret), "{secret} was sent");
    }
    assert!(bodies.contains("\"provider\":\"custom\""));
    assert!(bodies.contains("\"model\":\"custom\""));
}

#[tokio::test]
async fn an_unreachable_server_does_not_get_in_the_agents_way() {
    let b = Bench::new(closed_address());
    b.consent(TelemetryConsent::On).await;
    let mock = MockServer::start(vec![Reply::text("Hello.")]).await;
    let session = b.session(&mock).await;
    let started = std::time::Instant::now();
    b.turn(&session, "Hi").await;
    b.app.flush_telemetry().await;
    assert!(started.elapsed() < Duration::from_secs(20));
    let ResponseData::Session { session } = b
        .ok(Command::GetSession {
            session_id: session,
        })
        .await
    else {
        panic!()
    };
    assert_eq!(session.info.last_error, None);
    assert!(session.messages.iter().any(|m| m.text == "Hello."));
    assert!(b.status().await.pending > 0, "the events wait for later");
    assert!(!session
        .history
        .iter()
        .any(|e| matches!(e.event, CoreEvent::Error { .. })));
}

#[tokio::test]
async fn a_failing_server_keeps_the_events_for_later() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    b.consent(TelemetryConsent::On).await;
    b.ok(Command::StartPairing).await;
    *collector.status.lock().unwrap() = 500;
    b.app.flush_telemetry().await;
    let waiting = b.status().await.pending;
    assert!(waiting > 0);
    *collector.status.lock().unwrap() = 202;
    b.app.flush_telemetry().await;
    let status = b.status().await;
    assert_eq!(status.pending, 0);
    assert!(status.last_sent_at.is_some());
    let ResponseData::TelemetrySent { sent } = b.ok(Command::GetTelemetrySent).await else {
        panic!()
    };
    assert_eq!(
        sent.batches.iter().map(|s| s.status).collect::<Vec<_>>(),
        [Some(202), Some(500)]
    );
}

#[tokio::test]
async fn the_queue_is_bounded() {
    let b = Bench::new(closed_address());
    b.consent(TelemetryConsent::On).await;
    for _ in 0..telemetry::MAX_QUEUE + 50 {
        b.app.telemetry().record(Event::Feature {
            name: telemetry::Feature::Queue,
        });
    }
    assert_eq!(b.status().await.pending as usize, telemetry::MAX_QUEUE);
    let on_disk = std::fs::metadata(b.queue_file()).unwrap().len();
    assert!(on_disk < 200_000, "{on_disk} bytes");
}

#[tokio::test]
async fn resetting_the_id_leaves_no_trace_of_the_old_one() {
    let (url, collector) = Collector::start().await;
    let b = Bench::new(url);
    let old = b.consent(TelemetryConsent::On).await.install_id.unwrap();
    b.app.telemetry().record(Event::Feature {
        name: telemetry::Feature::Queue,
    });
    b.app.flush_telemetry().await;
    assert!(collector.bodies()[0].contains(&old));
    let ResponseData::Telemetry { telemetry: new } = b.ok(Command::ResetTelemetryId).await else {
        panic!()
    };
    let new = new.install_id.unwrap();
    assert_ne!(new, old);
    assert!(
        !b.all_files().contains(&old),
        "the old id is gone from every file"
    );
    b.app.telemetry().record(Event::Feature {
        name: telemetry::Feature::Queue,
    });
    b.app.flush_telemetry().await;
    let last = collector.bodies().last().unwrap().clone();
    assert!(last.contains(&new) && !last.contains(&old));
}

/// Checks a request body against the schema: the envelope, every event, every value.
fn check_body(schema: &Value, body: &Value) {
    let envelope = schema["envelope"].as_object().unwrap();
    for key in body.as_object().unwrap().keys() {
        assert!(envelope.contains_key(key), "unknown envelope key {key}");
    }
    assert_eq!(body["schema"], schema["schema"]);
    check_value(
        schema,
        &envelope["install_id"],
        &body["install_id"],
        "install_id",
    );
    check_value(schema, &envelope["sent_at"], &body["sent_at"], "sent_at");
    let app = envelope["app"].as_object().unwrap();
    for (key, value) in body["app"].as_object().unwrap() {
        let spec = app
            .get(key)
            .unwrap_or_else(|| panic!("unknown app key {key}"));
        check_value(schema, spec, value, key);
    }
    let events = body["events"].as_array().unwrap();
    assert!(events.len() <= schema["limits"]["max_events"].as_u64().unwrap() as usize);
    for event in events {
        check_event(schema, event);
    }
}

fn check_event(schema: &Value, event: &Value) {
    let keys: Vec<&String> = event.as_object().unwrap().keys().collect();
    for key in &keys {
        assert!(
            schema["event"].get(key.as_str()).is_some(),
            "unknown event key {key}"
        );
    }
    let name = event["name"].as_str().unwrap();
    let def = schema["events"]
        .get(name)
        .unwrap_or_else(|| panic!("{name} is not in the schema"));
    check_value(schema, &schema["event"]["at"], &event["at"], "at");
    for (key, value) in event["props"].as_object().unwrap() {
        let spec = def["props"]
            .get(key)
            .unwrap_or_else(|| panic!("{name}.{key} is not in the schema"));
        check_value(schema, spec, value, &format!("{name}.{key}"));
    }
}

fn check_value(schema: &Value, spec: &Value, value: &Value, at: &str) {
    let text = |max: usize, ok: fn(char) -> bool| {
        let s = value
            .as_str()
            .unwrap_or_else(|| panic!("{at}: {value} is not text"));
        assert!(
            !s.is_empty() && s.chars().count() <= max && s.chars().all(ok),
            "{at}: {s}"
        );
    };
    match spec["type"].as_str().unwrap() {
        "int" => assert!(
            value.as_u64().is_some_and(|n| n <= 1_000_000_000),
            "{at}: {value}"
        ),
        "ms" => assert!(value.as_u64().is_some(), "{at}: {value}"),
        "bool" => assert!(value.is_boolean(), "{at}: {value}"),
        "uuid" => {
            let s = value.as_str().unwrap();
            assert!(
                s.len() == 36 && uuid::Uuid::parse_str(s).is_ok(),
                "{at}: {s}"
            );
        }
        "version" => text(32, |c| c.is_ascii_alphanumeric() || ".-+".contains(c)),
        "locale" => text(12, |c| c.is_ascii_alphanumeric() || c == '-'),
        "model" => text(80, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || "._-/:".contains(c)
        }),
        "code" => text(40, |c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'
        }),
        "enum" => {
            let values = match spec.get("ref") {
                Some(name) => &schema["enums"][name.as_str().unwrap()],
                None => &spec["values"],
            };
            assert!(
                values.as_array().unwrap().contains(value),
                "{at}: {value} is not one of {values}"
            );
        }
        other => panic!("{at}: unknown type {other}"),
    }
}
