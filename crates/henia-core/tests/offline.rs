//! Working without a connection: a provider that cannot be reached does not fail the
//! message. The turn waits, marked offline, tries again after growing pauses on a clock
//! the test moves forward, and sends the message once the provider is back.

use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, LimitWait, LimitWaitKind, ProviderInput, ProviderKind, ResponseData, RunTarget,
    SessionState, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

/// A port on 127.0.0.1 where nothing listens until `up` puts a relay to the provider there.
struct Line {
    port: u16,
    target: String,
}

impl Line {
    fn down(mock: &MockServer) -> Self {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        Self {
            port,
            target: mock.url.trim_start_matches("http://").to_string(),
        }
    }

    fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The connection comes back: every connection to the port is passed on to the provider.
    async fn up(&self) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", self.port))
            .await
            .unwrap();
        let target = self.target.clone();
        tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let target = target.clone();
                tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
    }
}

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    session: String,
    _data: TempDir,
    _project: TempDir,
}

impl Bench {
    async fn new(base_url: String) -> Self {
        let data = tempfile::tempdir().unwrap();
        // The user's own global rule files stay out of the prompt here.
        std::env::set_var("HENIA_IMPORT_HOME", data.path());
        let project = tempfile::tempdir().unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "Local".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url,
            api_key: None,
            role: Default::default(),
        };
        app.handle(Command::SaveProvider { provider })
            .await
            .unwrap();
        let ResponseData::Session { session } = app
            .handle(Command::CreateSession {
                group_id: None,
                project_path: project.path().to_string_lossy().into_owned(),
                agent_id: None,
                parent_id: None,
                target: Some(RunTarget::Henia {
                    provider_id: "p".into(),
                    model: "m".into(),
                }),
            })
            .await
            .unwrap()
        else {
            panic!("expected a session")
        };
        Self {
            app,
            events,
            session: session.info.id,
            _data: data,
            _project: project,
        }
    }

    async fn send(&self, text: &str) {
        self.app
            .handle(Command::SendMessage {
                session_id: self.session.clone(),
                text: text.into(),
                delivery: None,
            })
            .await
            .unwrap();
    }

    async fn until(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(20), self.events.recv())
                .await
                .expect("timed out")
                .unwrap();
            if id == self.session && wanted(&event) {
                return event;
            }
        }
    }

    async fn paused(&mut self) -> LimitWait {
        match self.until(|e| matches!(e, Event::TurnPaused { .. })).await {
            Event::TurnPaused { wait } => wait,
            _ => unreachable!(),
        }
    }

    async fn finished(&mut self) -> TurnEnd {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    async fn state(&self) -> SessionState {
        let ResponseData::Session { session } = self
            .app
            .handle(Command::GetSession {
                session_id: self.session.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        session.info.state
    }
}

/// The text of every user message the provider got, over all requests.
/// Requests that carry `text` in a user message: tool descriptions may hold any word.
fn delivered(mock: &MockServer, text: &str) -> usize {
    mock.requests()
        .iter()
        .filter(|r| {
            r.body["messages"].as_array().is_some_and(|m| {
                m.iter()
                    .filter(|m| m["role"] == "user")
                    .any(|m| m["content"].to_string().contains(text))
            })
        })
        .count()
}

#[tokio::test]
async fn a_message_waits_for_the_provider_and_goes_once_when_it_is_back() {
    let mock = MockServer::start(vec![Reply::text("Back online.")]).await;
    let line = Line::down(&mock);
    let mut b = Bench::new(line.url()).await;

    b.send("summarize the notes").await;
    // No error: the turn waits, marked as offline, and tries again by itself soon.
    let wait = b.paused().await;
    assert_eq!(wait.kind, LimitWaitKind::Offline);
    assert_eq!(wait.attempt, 1);
    assert!(wait.until.is_some());
    assert_eq!(b.state().await, SessionState::WaitingForLimit);

    // Still down at the next try: a longer pause, no flood of requests.
    b.app.clock().advance(Duration::from_secs(5));
    let again = b.paused().await;
    assert_eq!(again.attempt, 2);
    assert!(again.until.unwrap() - wait.until.unwrap() >= 9_000);

    // The connection comes back; the next try sends the message, once.
    line.up().await;
    b.app.clock().advance(Duration::from_secs(10));
    assert_eq!(b.finished().await, TurnEnd::Finished);
    assert_eq!(delivered(&mock, "summarize the notes"), 1);
    assert_eq!(mock.requests().len(), 1);
    assert_eq!(b.state().await, SessionState::Done);
}

#[tokio::test]
async fn a_waiting_message_can_be_sent_now_or_cancelled() {
    let mock = MockServer::start(vec![Reply::text("Sent now.")]).await;
    let line = Line::down(&mock);
    let mut b = Bench::new(line.url()).await;

    // Cancelled: the turn ends and nothing is tried again.
    b.send("first").await;
    b.paused().await;
    b.app
        .handle(Command::CancelWait {
            session_id: b.session.clone(),
        })
        .await
        .unwrap();
    // It was never sent: it leaves the conversation, and the clients hear of it.
    b.until(|e| matches!(e, Event::InputWithdrawn { .. })).await;
    assert_eq!(b.finished().await, TurnEnd::Stopped);
    b.app.clock().advance(Duration::from_secs(600));

    // Sent now: once the connection is back, without waiting for the next try.
    b.send("second").await;
    b.paused().await;
    line.up().await;
    b.app
        .handle(Command::ContinueNow {
            session_id: b.session.clone(),
        })
        .await
        .unwrap();
    assert_eq!(b.finished().await, TurnEnd::Finished);
    assert_eq!(mock.requests().len(), 1);
    assert_eq!(delivered(&mock, "second"), 1);
    // The cancelled message never reaches the provider, not even with the next one.
    assert_eq!(delivered(&mock, "first"), 0);
}
