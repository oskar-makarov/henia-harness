//! Editing a message, asking again for a reply, the branches that leaves, and rolling the
//! project back to an earlier message, through the agent loop against a scripted provider.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionMode, ProviderInput, ProviderKind, ResponseData, Role,
    SessionSnapshot,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    session: String,
    project: TempDir,
    _data: TempDir,
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Harness {
    async fn new(replies: Vec<Reply>) -> Self {
        let mock = MockServer::start(replies).await;
        mock.set_models(json!({ "data": [{ "id": "mock-model" }] }));
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\nbeta\n").unwrap();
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
                mode: PermissionMode::FullAccess,
            },
        )
        .await;
        Self {
            app,
            events,
            mock,
            session,
            project,
            _data: data,
        }
    }

    async fn run(&self, command: Command) -> ResponseData {
        request(&self.app, command).await
    }

    async fn send(&mut self, text: &str) {
        self.run(Command::SendMessage {
            delivery: None,
            session_id: self.session.clone(),
            text: text.into(),
        })
        .await;
        self.turn_end().await;
    }

    async fn turn_end(&mut self) {
        loop {
            let (session, event) =
                tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                    .await
                    .expect("timed out waiting for an event")
                    .expect("event channel closed");
            if session == self.session && matches!(event, Event::TurnFinished { .. }) {
                return;
            }
        }
    }

    async fn snapshot(&self) -> SessionSnapshot {
        match self
            .run(Command::GetSession {
                session_id: self.session.clone(),
            })
            .await
        {
            ResponseData::Session { session } => *session,
            other => panic!("unexpected response {other:?}"),
        }
    }

    fn last_request_texts(&self) -> Vec<String> {
        let requests = self.mock.requests();
        let body: &Value = &requests.last().unwrap().body;
        body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["role"] != "system")
            .map(|m| m["content"].as_str().unwrap_or_default().to_string())
            .collect()
    }
}

fn texts(snapshot: &SessionSnapshot) -> Vec<String> {
    snapshot
        .messages
        .iter()
        .filter(|m| m.role != Role::Tool)
        .map(|m| m.text.clone())
        .collect()
}

#[tokio::test]
async fn edit_and_retry_keep_the_old_branch() {
    let mut h = Harness::new(vec![
        Reply::text("first answer"),
        Reply::text("second answer"),
        Reply::text("answer to the edit"),
        Reply::text("answer asked again"),
    ])
    .await;
    h.send("one").await;
    h.send("two").await;
    let before = h.snapshot().await;
    let two = before.messages[2].id.clone();

    h.run(Command::EditMessage {
        session_id: h.session.clone(),
        message_id: two.clone(),
        text: "two, better".into(),
    })
    .await;
    h.turn_end().await;
    let edited = h.snapshot().await;
    assert_eq!(
        texts(&edited),
        ["one", "first answer", "two, better", "answer to the edit"]
    );
    assert_eq!(
        h.last_request_texts(),
        ["one", "first answer", "two, better"],
        "the model saw only the new branch"
    );
    assert_eq!(edited.forks.len(), 1);
    let fork = edited.forks[0].clone();
    assert_eq!((fork.active, fork.count), (1, 2));
    assert_eq!(fork.first_id, edited.messages[2].id);
    // The feed history follows the branch too.
    let delivered: Vec<String> = edited
        .history
        .iter()
        .filter_map(|e| match &e.event {
            Event::InputDelivered { message, .. } => Some(message.text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(delivered, ["one", "two, better"]);

    // Asked again: the reply becomes a branch of its own.
    let reply = edited.messages[3].id.clone();
    h.run(Command::RetryMessage {
        session_id: h.session.clone(),
        message_id: reply,
    })
    .await;
    h.turn_end().await;
    let retried = h.snapshot().await;
    assert_eq!(
        texts(&retried),
        ["one", "first answer", "two, better", "answer asked again"]
    );
    assert_eq!(retried.forks.len(), 2);

    // Back to the first branch of the first fork.
    h.run(Command::SwitchBranch {
        session_id: h.session.clone(),
        anchor: fork.anchor.clone(),
        index: 0,
    })
    .await;
    let back = h.snapshot().await;
    assert_eq!(
        texts(&back),
        ["one", "first answer", "two", "second answer"]
    );
    assert_eq!(back.forks.len(), 1);
    assert_eq!(back.forks[0].active, 0);
    let ResponseData::Branches { forks } = h
        .run(Command::GetBranches {
            session_id: h.session.clone(),
        })
        .await
    else {
        panic!("expected branches")
    };
    assert_eq!(forks[0].tails.len(), 2);
    assert_eq!(forks[0].tails[1][0].text, "two, better");
    let _ = h.project.path();
}

#[tokio::test]
async fn rewind_puts_files_back_and_warns_about_hand_edits() {
    let write = |content: &str| {
        Reply::tool_calls(&[(
            "c1",
            "write_file",
            &json!({ "path": "notes.txt", "content": content }).to_string(),
        )])
    };
    let create = Reply::tool_calls(&[(
        "c2",
        "write_file",
        &json!({ "path": "src/new.rs", "content": "fn main() {}\n" }).to_string(),
    )]);
    let mut h = Harness::new(vec![
        write("gamma\n"),
        Reply::text("changed it"),
        create,
        Reply::text("added a file"),
    ])
    .await;
    h.send("change the notes").await;
    h.send("add a file").await;
    let notes = h.project.path().join("notes.txt");
    let created = h.project.path().join("src/new.rs");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "gamma\n");
    assert!(created.exists());
    let first = h.snapshot().await.messages[0].id.clone();

    let preview = match h
        .run(Command::GetRewindPreview {
            session_id: h.session.clone(),
            message_id: first.clone(),
        })
        .await
    {
        ResponseData::RewindPreview { preview } => preview,
        other => panic!("unexpected response {other:?}"),
    };
    let mut paths: Vec<&str> = preview.files.iter().map(|f| f.path.as_str()).collect();
    paths.sort();
    assert_eq!(paths, ["notes.txt", "src/new.rs"]);
    assert!(preview.files.iter().all(|f| !f.changed_by_hand));
    assert!(preview.messages >= 4);

    // The user edits the file by hand: the preview says so and force is needed.
    fs::write(&notes, "my own words\n").unwrap();
    let rewind = |force| Command::Rewind {
        session_id: h.session.clone(),
        message_id: first.clone(),
        mode: henia_protocol::RewindMode::Both,
        force,
    };
    assert!(h.app.handle(rewind(false)).await.is_err());
    let ResponseData::Rewound { files, text } = h.run(rewind(true)).await else {
        panic!("expected a rewind")
    };
    assert_eq!(files.len(), 2);
    assert_eq!(text, "change the notes");
    assert_eq!(fs::read_to_string(&notes).unwrap(), "alpha\nbeta\n");
    assert!(!created.exists());
    let after = h.snapshot().await;
    assert!(after.messages.is_empty(), "the conversation went back too");
    // The old conversation is a branch; the switcher shows once the new one has a message.
    assert_eq!(after.forks.len(), 1);
    assert_eq!(after.forks[0].first_id, "");
}
