//! `ask_owner` through Henia's own agent loop against a scripted provider.

use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, OwnerQuestion, ProviderInput, ProviderKind, ResponseData, Role,
    SessionSnapshot, SessionState, ToolResult, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<Event>,
    mock: MockServer,
    session: String,
    _project: TempDir,
    data: TempDir,
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn open(data: &TempDir) -> Arc<App> {
    App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap()
}

fn ask(id: &str, question: &str, wait: bool) -> Reply {
    let arguments = json!({ "question": question, "options": ["Blue", "Green"], "wait": wait });
    Reply::tool_calls(&[(id, "ask_owner", &arguments.to_string())])
}

fn say(text: &str) -> Reply {
    Reply::sse(vec![
        henia_provider::mock::data(json!({ "content": text })),
        henia_provider::mock::finish("stop"),
        henia_provider::mock::DONE.into(),
    ])
}

impl Harness {
    async fn new(replies: Vec<Reply>) -> Self {
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let app = open(&data);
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
        let create = Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            agent_id: None,
            project_path: project.path().to_string_lossy().into_owned(),
        };
        let ResponseData::Session { session } = request(&app, create).await else {
            panic!("expected a session")
        };
        let session = session.info.id;
        let model = Command::SetModel {
            session_id: session.clone(),
            provider_id: provider.id,
            model: "mock-model".into(),
        };
        request(&app, model).await;
        Self {
            app,
            events,
            seen: Vec::new(),
            mock,
            session,
            _project: project,
            data,
        }
    }

    async fn send(&self, text: &str) {
        let command = Command::SendMessage {
            delivery: None,
            session_id: self.session.clone(),
            text: text.into(),
        };
        request(&self.app, command).await;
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

    async fn asked(&mut self) -> OwnerQuestion {
        match self
            .until(|e| matches!(e, Event::QuestionAsked { .. }))
            .await
        {
            Event::QuestionAsked { question } => question,
            _ => unreachable!(),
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

    async fn answer(&self, question: &OwnerQuestion, answer: Option<&str>) -> Result<(), String> {
        self.app
            .handle(Command::AnswerQuestion {
                session_id: self.session.clone(),
                question_id: question.id.clone(),
                answer: answer.map(str::to_string),
            })
            .await
            .map(|_| ())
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

    fn results(&self) -> Vec<String> {
        self.seen
            .iter()
            .filter_map(|e| match e {
                Event::ToolCallFinished {
                    result: ToolResult::Text { text },
                    ..
                } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn offered(&self) -> Vec<String> {
        self.mock.requests()[0].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["function"]["name"].as_str().map(str::to_string))
            .collect()
    }
}

fn user_texts(snapshot: &SessionSnapshot) -> Vec<&str> {
    snapshot
        .messages
        .iter()
        .filter(|m| m.role == Role::User)
        .map(|m| m.text.as_str())
        .collect()
}

#[tokio::test]
async fn a_waiting_question_stops_the_turn_until_the_answer() {
    let mut h = Harness::new(vec![ask("c1", "Which colour?", true), say("Done.")]).await;
    h.send("paint it").await;
    let question = h.asked().await;
    assert_eq!(question.question, "Which colour?");
    assert_eq!(question.options, ["Blue", "Green"]);
    assert_eq!(question.call_id, "c1");
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::WaitingForUser);
    assert_eq!(snapshot.info.open_questions, 1);
    assert_eq!(snapshot.questions.len(), 1);
    assert!(h.offered().contains(&"ask_owner".to_string()));

    h.answer(&question, Some("Green")).await.unwrap();
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(h.results(), ["The owner answered: Green"]);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.open_questions, 0);
    assert!(snapshot.questions.is_empty());
    assert!(h.answer(&question, Some("Blue")).await.is_err());
}

#[tokio::test]
async fn a_question_that_does_not_wait_survives_a_restart_and_is_answered_by_message() {
    let mut h = Harness::new(vec![
        ask("c1", "Which colour?\nFor the door.", false),
        say("I went on."),
        say("Painting it blue."),
    ])
    .await;
    h.send("paint it").await;
    let question = h.asked().await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h.results()[0].contains("go on"), "{:?}", h.results());

    // The same data folder in a new core: the question is still there.
    h.app.close().await;
    h.app = open(&h.data);
    h.events = h.app.subscribe();
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.open_questions, 1);
    assert_eq!(snapshot.questions[0].id, question.id);

    h.answer(&question, Some("Blue")).await.unwrap();
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let snapshot = h.snapshot().await;
    assert_eq!(
        user_texts(&snapshot)[1],
        "> Which colour?\n> For the door.\n\nBlue"
    );
    assert_eq!(snapshot.info.open_questions, 0);
}

#[tokio::test]
async fn a_stop_takes_back_the_waiting_question_and_reopens_a_dropped_answer() {
    let mut h = Harness::new(vec![
        ask("c1", "First?", false),
        ask("c2", "Second?", true),
        say("Never asked for."),
    ])
    .await;
    h.send("go").await;
    let first = h.asked().await;
    let second = h.asked().await;
    // The turn runs, so the answer to the first waits in the queue.
    h.answer(&first, Some("yes")).await.unwrap();
    assert_eq!(h.snapshot().await.questions.len(), 1);
    let stop = Command::Stop {
        session_id: h.session.clone(),
    };
    request(&h.app, stop).await;
    assert_eq!(h.turn_end().await, TurnEnd::Stopped);
    let reopened = h.asked().await;
    assert_eq!(reopened.id, first.id);
    assert_eq!(reopened.draft.as_deref(), Some("yes"));
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.questions.len(), 1);
    assert_eq!(snapshot.info.open_questions, 1);
    assert!(h.answer(&second, Some("late")).await.is_err());

    h.answer(&reopened, None).await.unwrap();
    assert_eq!(h.snapshot().await.info.open_questions, 0);
}

#[tokio::test]
async fn a_closed_core_keeps_the_question_it_was_waiting_for() {
    let mut h = Harness::new(vec![ask("c1", "Which colour?", true)]).await;
    h.send("paint it").await;
    let question = h.asked().await;
    h.app.close().await;
    h.turn_end().await;
    h.app = open(&h.data);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.questions[0].id, question.id);
    assert!(!snapshot.questions[0].wait);
    assert_ne!(snapshot.info.state, SessionState::WaitingForUser);
}
