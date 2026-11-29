//! Messages to support and the summary of past usage, against a stand-in for the server:
//! support asks for a proof of work, as the real one does, and is open to everyone; the
//! summary needs an install the server knows from a batch.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, State};
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event as CoreEvent, ProviderInput, ProviderKind, ResponseData, RunTarget,
    SupportImage, SupportOutcome, SupportRequest, TelemetryConsent, TelemetryPast, TelemetryStatus,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;

/// What the stand-in server saw, in order: the path, the install id and the status it gave.
type Seen = Arc<Mutex<Vec<(String, String, u16)>>>;

#[derive(Clone, Default)]
struct Server {
    seen: Seen,
    known: Arc<Mutex<Vec<String>>>,
    support_bodies: Arc<Mutex<Vec<Vec<u8>>>>,
    summaries: Arc<Mutex<Vec<String>>>,
    /// Challenges handed out, and how many answers to refuse as already used (409).
    challenges: Arc<Mutex<Vec<String>>>,
    stale: Arc<Mutex<u32>>,
}

/// Bits of work the stand-in asks for: little, so tests stay quick.
const BITS: u32 = 8;

/// A form field of a multipart body.
fn field(text: &str, name: &str) -> Option<String> {
    text.split(&format!("name=\"{name}\"\r\n\r\n"))
        .nth(1)
        .and_then(|rest| rest.split("\r\n").next())
        .map(str::to_string)
}

fn zero_bits(digest: &[u8]) -> u32 {
    let mut bits = 0;
    for byte in digest {
        if *byte != 0 {
            return bits + byte.leading_zeros();
        }
        bits += 8;
    }
    bits
}

impl Server {
    async fn start() -> (String, Self) {
        let server = Self::default();
        async fn telemetry(State(s): State<Server>, body: String) -> StatusCode {
            let id = serde_json::from_str::<Value>(&body).unwrap()["install_id"]
                .as_str()
                .unwrap()
                .to_string();
            s.known.lock().unwrap().push(id.clone());
            s.seen.lock().unwrap().push(("telemetry".into(), id, 202));
            StatusCode::ACCEPTED
        }
        async fn challenge(State(s): State<Server>) -> Json<Value> {
            let mut list = s.challenges.lock().unwrap();
            let challenge = format!("challenge-{}", list.len());
            list.push(challenge.clone());
            s.seen
                .lock()
                .unwrap()
                .push(("challenge".into(), String::new(), 200));
            Json(json!({ "challenge": challenge, "bits": BITS, "expires": 0 }))
        }
        async fn support(
            State(s): State<Server>,
            body: axum::body::Bytes,
        ) -> (StatusCode, Json<Value>) {
            use sha2::{Digest, Sha256};
            let text = String::from_utf8_lossy(&body).into_owned();
            let id = field(&text, "install_id").unwrap_or_default();
            s.support_bodies.lock().unwrap().push(body.to_vec());
            let challenge = field(&text, "challenge").unwrap_or_default();
            let nonce = field(&text, "nonce").unwrap_or_default();
            let digest = Sha256::digest(format!("{challenge}:{nonce}").as_bytes());
            let issued = s.challenges.lock().unwrap().contains(&challenge);
            let stale = {
                let mut stale = s.stale.lock().unwrap();
                let now = *stale > 0;
                *stale = stale.saturating_sub(1);
                now
            };
            let (status, answer) = if !issued || zero_bits(&digest) < BITS {
                (400, json!({ "error": "invalid", "field": "challenge" }))
            } else if stale {
                (409, json!({ "error": "challenge used" }))
            } else {
                (201, json!({ "id": "ticket-1" }))
            };
            s.seen.lock().unwrap().push(("support".into(), id, status));
            (StatusCode::from_u16(status).unwrap(), Json(answer))
        }
        async fn summary(State(s): State<Server>, body: String) -> StatusCode {
            let id = serde_json::from_str::<Value>(&body).unwrap()["install_id"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let mut summaries = s.summaries.lock().unwrap();
            let status = if !s.known.lock().unwrap().contains(&id) {
                403
            } else if summaries.iter().any(|b| b.contains(&id)) {
                409
            } else {
                202
            };
            summaries.push(body);
            s.seen.lock().unwrap().push(("summary".into(), id, status));
            StatusCode::from_u16(status).unwrap()
        }
        let router = Router::new()
            .route("/v1/telemetry", post(telemetry))
            .route("/v1/support", post(support))
            .route("/v1/support/challenge", axum::routing::get(challenge))
            .route("/v1/telemetry/summary", post(summary))
            .layer(DefaultBodyLimit::max(64 << 20))
            .with_state(server.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (url, server)
    }

    fn seen(&self) -> Vec<(String, u16)> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(path, _, status)| (path.clone(), *status))
            .collect()
    }
}

struct Bench {
    app: Arc<App>,
    data: TempDir,
    project: TempDir,
}

impl Bench {
    fn new(base: &str) -> Self {
        std::env::set_var("HENIA_NO_BROWSER", "1");
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        app.telemetry().set_base(base);
        Self {
            app,
            data,
            project: tempfile::tempdir().unwrap(),
        }
    }

    async fn ok(&self, command: Command) -> ResponseData {
        self.app.handle(command).await.expect("command failed")
    }

    async fn status(&self, command: Command) -> TelemetryStatus {
        match self.ok(command).await {
            ResponseData::Telemetry { telemetry } => telemetry,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn consent(&self, consent: TelemetryConsent) -> TelemetryStatus {
        self.status(Command::SetTelemetryConsent { consent }).await
    }

    async fn support(&self, request: SupportRequest) -> SupportOutcome {
        match self.ok(Command::SendSupport { request }).await {
            ResponseData::Support { outcome } => outcome,
            other => panic!("unexpected {other:?}"),
        }
    }

    async fn past(&self) -> Value {
        match self.ok(Command::GetTelemetryPast).await {
            ResponseData::TelemetryPast { body } => serde_json::from_str(&body).unwrap(),
            other => panic!("unexpected {other:?}"),
        }
    }

    /// One session with one finished turn on a provider of the user's own.
    async fn work(&self, mock: &MockServer) {
        let provider = ProviderInput {
            id: Some("mine".into()),
            name: "Secret lab provider".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: Some("sk-marker-key-7731".into()),
            role: Default::default(),
        };
        self.ok(Command::SaveProvider { provider }).await;
        let ResponseData::Session { session } = self
            .ok(Command::CreateSession {
                group_id: None,
                project_path: self.project.path().to_string_lossy().into_owned(),
                agent_id: None,
                parent_id: None,
                target: Some(RunTarget::Henia {
                    provider_id: "mine".into(),
                    model: "marker-model-x".into(),
                }),
            })
            .await
        else {
            panic!()
        };
        let id = session.info.id;
        let mut events = self.app.subscribe();
        self.ok(Command::SendMessage {
            session_id: id.clone(),
            text: "hello".into(),
            delivery: None,
        })
        .await;
        loop {
            let (from, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("timed out")
                .unwrap();
            if from == id && matches!(event, CoreEvent::TurnFinished { .. }) {
                return;
            }
        }
    }

    /// Moves everything stored so far `days` days back, as if it happened then.
    fn age(&self, days: u64) {
        let ms = (days * 24 * 60 * 60 * 1000) as i64;
        let db = rusqlite::Connection::open(self.data.path().join("henia.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute_batch(&format!(
            "UPDATE events SET ts = ts - {ms};
             UPDATE sessions SET info = json_set(info, '$.created_at', json_extract(info, '$.created_at') - {ms});
             UPDATE usage SET body = json_set(body, '$.at', json_extract(body, '$.at') - {ms});"
        ))
        .unwrap();
    }

    /// A finished turn long ago, beyond the days of the summary.
    fn turn_long_ago(&self, days: u64) {
        let ts = chrono::Utc::now().timestamp_millis() as u64 - days * 24 * 60 * 60 * 1000;
        let db = rusqlite::Connection::open(self.data.path().join("henia.db")).unwrap();
        db.execute(
            "INSERT INTO events (session_id, ts, body) VALUES ('old', ?1, '{\"type\":\"TurnFinished\"}')",
            [ts as i64],
        )
        .unwrap();
    }
}

fn request(images: Vec<Vec<u8>>) -> SupportRequest {
    SupportRequest {
        diagnostics_id: None,
        name: "Ann Example".into(),
        email: "ann@example.test".into(),
        message: "The app stops\nwhen I open a project.".into(),
        terms_version: "2026-11-14".into(),
        privacy_version: "2026-11-14".into(),
        images: images
            .into_iter()
            .enumerate()
            .map(|(i, bytes)| SupportImage {
                name: format!("shot {i}.png"),
                data: base64::engine::general_purpose::STANDARD.encode(bytes),
            })
            .collect(),
    }
}

/// A PNG of `size` bytes: the signature, then filler.
fn png(size: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.resize(size, 7);
    bytes
}

#[tokio::test]
async fn support_is_open_to_everyone_and_carries_a_proof_of_work() {
    let (base, server) = Server::start().await;
    let b = Bench::new(&base);

    // A bad address is caught before the network.
    let mut bad = request(vec![]);
    bad.email = "ann@example".into();
    assert!(
        matches!(b.support(bad).await, SupportOutcome::Invalid { field, .. } if field == "email")
    );
    assert!(server.seen().is_empty());

    // Usage data was never chosen: the message goes anyway, after the work, without an id
    // and without any batch.
    let outcome = b.support(request(vec![png(1000)])).await;
    assert_eq!(
        outcome,
        SupportOutcome::Sent {
            id: "ticket-1".into()
        }
    );
    assert_eq!(
        server.seen(),
        vec![("challenge".into(), 200), ("support".into(), 201)]
    );
    let body = String::from_utf8_lossy(&server.support_bodies.lock().unwrap()[0]).into_owned();
    assert!(field(&body, "install_id").is_none());
    assert!(field(&body, "nonce").is_some());

    // With usage data on, the install id goes too, and still no batch is needed first.
    let status = b.consent(TelemetryConsent::On).await;
    b.support(request(vec![])).await;
    let body = String::from_utf8_lossy(&server.support_bodies.lock().unwrap()[1]).into_owned();
    assert_eq!(field(&body, "install_id"), status.install_id);
    assert!(!server.seen().iter().any(|(path, _)| path == "telemetry"));
}

#[tokio::test]
async fn a_used_challenge_is_fetched_again_once() {
    let (base, server) = Server::start().await;
    let b = Bench::new(&base);
    *server.stale.lock().unwrap() = 1;
    assert_eq!(
        b.support(request(vec![])).await,
        SupportOutcome::Sent {
            id: "ticket-1".into()
        }
    );
    assert_eq!(
        server.seen(),
        vec![
            ("challenge".into(), 200),
            ("support".into(), 409),
            ("challenge".into(), 200),
            ("support".into(), 201)
        ]
    );
    // Refused again: only one more try, then the answer is shown.
    *server.stale.lock().unwrap() = 5;
    assert!(matches!(
        b.support(request(vec![])).await,
        SupportOutcome::Failed { status: 409 }
    ));
}

#[tokio::test]
async fn five_images_of_five_megabytes_arrive_whole() {
    let (base, server) = Server::start().await;
    let b = Bench::new(&base);
    let images = vec![png(5 * 1024 * 1024); 5];
    assert_eq!(
        b.support(request(images)).await,
        SupportOutcome::Sent {
            id: "ticket-1".into()
        }
    );
    let body = server.support_bodies.lock().unwrap()[0].clone();
    let text = String::from_utf8_lossy(&body);
    for field in [
        "name",
        "email",
        "message",
        "app_version",
        "os",
        "terms_version",
        "privacy_version",
        "challenge",
        "nonce",
    ] {
        assert!(
            text.contains(&format!("name=\"{field}\"")),
            "{field} is missing"
        );
    }
    assert_eq!(text.matches("name=\"image\"; filename=").count(), 5);
    assert!(body.len() > 25 * 1024 * 1024);

    // One more image, or one too large, is refused here, before anything is sent.
    for images in [vec![png(1000); 6], vec![png(5 * 1024 * 1024 + 1)]] {
        assert!(
            matches!(b.support(request(images)).await, SupportOutcome::Invalid { field, .. } if field == "image")
        );
    }
    assert_eq!(server.support_bodies.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_past_summary_goes_once_and_holds_only_days_before_the_yes() {
    let (base, server) = Server::start().await;
    let b = Bench::new(&base);
    let mock = MockServer::start(vec![Reply::text("Hi."), Reply::text("Again.")]).await;
    b.work(&mock).await;
    b.age(3);
    b.turn_long_ago(100);
    // Today's work is after the yes and stays out.
    b.work(&mock).await;

    // Asking for it before the yes needs usage data on.
    assert!(b
        .app
        .handle(Command::SetTelemetryPast { send: true })
        .await
        .is_err());

    // The preview, before the yes: no id, one day, three days ago.
    let preview = b.past().await;
    assert_eq!(preview["install_id"], Value::Null);
    let days = preview["days"].as_array().unwrap();
    assert_eq!(days.len(), 1, "{preview}");
    let day = &days[0];
    let three_days_ago = (chrono::Local::now() - chrono::Duration::days(3))
        .format("%Y-%m-%d")
        .to_string();
    assert_eq!(day["date"], json!(three_days_ago));
    // The second session is from today, after the day of the yes would begin.
    assert_eq!(day["sessions"], json!(1));
    assert_eq!(day["turns"], json!(1));
    assert_eq!(day["engines"], json!({ "native": 1 }));
    // The user's own provider and model never show by name.
    let text = preview.to_string();
    for private in ["marker-model-x", "mine", "Secret lab", "sk-marker", "hello"] {
        assert!(!text.contains(private), "{private} in {text}");
    }
    assert_eq!(day["models"], json!({ "custom": 1 }));

    let status = b.consent(TelemetryConsent::On).await;
    assert_eq!(status.past, TelemetryPast::No);
    let status = b.status(Command::SetTelemetryPast { send: true }).await;
    assert_eq!(status.past, TelemetryPast::Wanted);

    // It goes after the first batch the server took, once.
    b.app.flush_telemetry().await;
    b.app.flush_telemetry().await;
    let seen: Vec<String> = server.seen().into_iter().map(|(p, _)| p).collect();
    assert_eq!(
        seen.iter().filter(|p| *p == "summary").count(),
        1,
        "{seen:?}"
    );
    assert_eq!(seen[0], "telemetry");
    let ResponseData::Telemetry { telemetry } = b.ok(Command::GetTelemetry).await else {
        panic!()
    };
    assert_eq!(telemetry.past, TelemetryPast::Sent);

    // What went out is the preview with the id, and the log of what was sent shows it.
    let sent: Value = serde_json::from_str(&server.summaries.lock().unwrap()[0]).unwrap();
    assert_eq!(sent["install_id"], json!(telemetry.install_id));
    assert_eq!(sent["days"], preview["days"]);
    let ResponseData::TelemetrySent { sent: log } = b.ok(Command::GetTelemetrySent).await else {
        panic!()
    };
    assert!(log
        .batches
        .iter()
        .any(|x| x.url.ends_with("/v1/telemetry/summary")));

    // A no forgets the wish; a summary already sent is not sent again.
    b.consent(TelemetryConsent::Off).await;
    let status = b.consent(TelemetryConsent::On).await;
    assert_eq!(status.past, TelemetryPast::No);
}
