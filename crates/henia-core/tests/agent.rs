//! The agent loop against a scripted provider and a temporary project folder.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, Instant};

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionDecision, PermissionKind, PermissionMode, PermissionRequest,
    ProviderInput, ProviderKind, ResponseData, Role, SessionSnapshot, SessionState, ToolResult,
    TurnEnd, Usage,
};
use henia_provider::mock::{data, finish, usage, MockServer, Reply, DONE};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

const KEY: &str = "sk-henia-secret-0123456789";

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    /// Every event received so far.
    seen: Vec<Event>,
    mock: MockServer,
    session: String,
    project: TempDir,
    data: TempDir,
}

fn data_dir(dir: &TempDir) -> DataDir {
    DataDir {
        path: dir.path().to_path_buf(),
        portable: true,
    }
}

/// One tool call with JSON arguments.
fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Harness {
    async fn new(mode: PermissionMode, replies: Vec<Reply>) -> Self {
        Self::with_models(mode, replies, None).await
    }

    async fn with_models(mode: PermissionMode, replies: Vec<Reply>, models: Option<Value>) -> Self {
        let mock = MockServer::start(replies).await;
        if let Some(models) = models {
            mock.set_models(models);
        }
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\nbeta\ngamma\n").unwrap();
        let app = App::open(&data_dir(&data)).unwrap();
        let events = app.subscribe();

        let provider = ProviderInput {
            id: None,
            name: "Mock".into(),
            kind: ProviderKind::Venice,
            base_url: mock.url.clone(),
            api_key: Some(KEY.into()),
            role: Default::default(),
        };
        let ResponseData::Provider { provider } =
            request(&app, Command::SaveProvider { provider }).await
        else {
            panic!("expected a provider")
        };
        let project_path = project.path().to_string_lossy().into_owned();
        let ResponseData::Session { session } = request(
            &app,
            Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                agent_id: None,
                project_path,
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
            project,
            data,
        }
    }

    /// Sends a user message. Returns the queue id if it was queued.
    async fn send(&self, text: &str) -> Option<String> {
        let command = Command::SendMessage {
            delivery: None,
            session_id: self.session.clone(),
            text: text.into(),
        };
        match request(&self.app, command).await {
            ResponseData::MessageAccepted { queue_id } => queue_id,
            other => panic!("unexpected response {other:?}"),
        }
    }

    /// Waits for the next event of the session that satisfies `wanted`.
    async fn until(&mut self, wanted: impl Fn(&Event) -> bool) -> Event {
        let deadline = Duration::from_secs(30);
        loop {
            let (session, event) = tokio::time::timeout(deadline, self.events.recv())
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

    async fn turn_end(&mut self) -> (TurnEnd, Usage, Option<f64>) {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished {
                reason,
                usage,
                cost,
                ..
            } => (reason, usage, cost),
            _ => unreachable!(),
        }
    }

    async fn permission(&mut self) -> PermissionRequest {
        match self
            .until(|e| matches!(e, Event::PermissionRequested { .. }))
            .await
        {
            Event::PermissionRequested { request } => request,
            _ => unreachable!(),
        }
    }

    async fn resolve(&self, request: &PermissionRequest, decision: PermissionDecision) {
        let command = Command::ResolvePermission {
            session_id: self.session.clone(),
            request_id: request.request_id.clone(),
            decision,
        };
        request_ok(&self.app, command).await;
    }

    async fn stop(&self) {
        request_ok(
            &self.app,
            Command::Stop {
                session_id: self.session.clone(),
            },
        )
        .await;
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

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.project.path().join(name)).unwrap()
    }

    /// The messages of the n-th chat request the provider received.
    fn sent(&self, n: usize) -> Vec<Value> {
        self.mock.requests()[n].body["messages"]
            .as_array()
            .unwrap()
            .clone()
    }

    /// Results of finished tool calls, in order.
    fn results(&self) -> Vec<(ToolResult, bool)> {
        self.seen
            .iter()
            .filter_map(|event| match event {
                Event::ToolCallFinished {
                    result, is_error, ..
                } => Some((result.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn count(&self, wanted: impl Fn(&Event) -> bool) -> usize {
        self.seen.iter().filter(|e| wanted(e)).count()
    }
}

async fn request_ok(app: &App, command: Command) {
    assert!(matches!(request(app, command).await, ResponseData::Ok));
}

fn content(message: &Value) -> &str {
    message["content"].as_str().unwrap()
}

#[tokio::test]
async fn reads_a_file_and_answers() {
    let models = json!({ "data": [{
        "id": "mock-model", "context_length": 50000,
        "model_spec": { "pricing": { "input": { "usd": 1.0 }, "output": { "usd": 2.0 } } }
    }] });
    let replies = vec![
        call("c1", "read_file", json!({ "path": "notes.txt" })),
        Reply::text("It has three lines."),
    ];
    let mut h = Harness::with_models(PermissionMode::Ask, replies, Some(models)).await;
    assert_eq!(h.send("What is in notes.txt?").await, None);
    let (reason, usage, cost) = h.turn_end().await;

    assert_eq!(reason, TurnEnd::Finished);
    assert_eq!(
        (usage.prompt_tokens, usage.completion_tokens),
        (200, 20),
        "usage of both requests is summed"
    );
    assert_eq!(cost, Some((200.0 * 1.0 + 20.0 * 2.0) / 1_000_000.0));
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );

    let second = h.sent(1);
    // The budget line closes the request, after the conversation.
    let (note, rest) = second.split_last().unwrap();
    assert!(content(note).starts_with("[Henia status"), "{note}");
    let tool = rest.last().unwrap();
    assert_eq!(tool["role"], "tool");
    assert_eq!(tool["tool_call_id"], "c1");
    assert_eq!(content(tool), "alpha\nbeta\ngamma\n");

    let snapshot = h.snapshot().await;
    let roles: Vec<Role> = snapshot.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
    assert_eq!(snapshot.messages[3].text, "It has three lines.");
    assert_eq!(snapshot.info.state, SessionState::Done);
    assert_eq!(snapshot.info.title, "What is in notes.txt?");
    assert_eq!(snapshot.info.context_tokens, 110);
}

#[tokio::test]
async fn edit_waits_for_permission_then_applies() {
    let edit = json!({ "path": "notes.txt", "old_string": "beta", "new_string": "BETA" });
    let replies = vec![call("c1", "edit_file", edit), Reply::text("Done.")];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Shout the second line").await;

    let asked = h.permission().await;
    assert_eq!(asked.kind, PermissionKind::Edit);
    assert_eq!(asked.path.as_deref(), Some("notes.txt"));
    assert_eq!(
        h.file("notes.txt"),
        "alpha\nbeta\ngamma\n",
        "nothing changes before the answer"
    );
    let waiting = h.snapshot().await;
    assert_eq!(waiting.info.state, SessionState::WaitingForUser);
    assert_eq!(
        waiting.pending_permission.unwrap().request_id,
        asked.request_id
    );

    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    assert_eq!(h.file("notes.txt"), "alpha\nBETA\ngamma\n");
    let (result, is_error) = h.results().remove(0);
    let ToolResult::Diff { path, diff } = result else {
        panic!("expected a diff")
    };
    assert!(!is_error);
    assert_eq!(path, "notes.txt");
    assert!(diff.contains("-beta") && diff.contains("+BETA"), "{diff}");
    assert!(h.snapshot().await.pending_permission.is_none());
}

#[tokio::test]
async fn snapshot_history_lets_a_client_redraw_the_session() {
    let edit = json!({ "path": "notes.txt", "old_string": "beta", "new_string": "BETA" });
    let replies = vec![call("c1", "edit_file", edit), Reply::text("Done.")];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Shout the second line").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    h.turn_end().await;

    let history = h.snapshot().await.history;
    let kinds: Vec<&str> = history
        .iter()
        .filter_map(|timed| match &timed.event {
            Event::InputDelivered { .. } => Some("input"),
            Event::MessageStarted { .. } => Some("message"),
            Event::ToolCallStarted { .. } => Some("call"),
            Event::PermissionRequested { .. } => Some("permission"),
            Event::ToolCallFinished { .. } => Some("result"),
            Event::TurnFinished { .. } => Some("turn"),
            _ => None,
        })
        .collect();
    assert_eq!(
        kinds,
        [
            "input",
            "message",
            "call",
            "permission",
            "result",
            "message",
            "turn"
        ]
    );
    assert!(
        history
            .windows(2)
            .all(|w| w[0].at <= w[1].at && w[0].at > 0),
        "events carry their time in order"
    );
    assert!(
        !history
            .iter()
            .any(|t| matches!(t.event, Event::TextDelta { .. })),
        "streaming fragments are not stored"
    );
}

#[tokio::test]
async fn denied_edit_leaves_the_file_alone() {
    let edit = json!({ "path": "notes.txt", "old_string": "beta", "new_string": "BETA" });
    let replies = vec![call("c1", "edit_file", edit), Reply::text("Understood.")];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Shout the second line").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(h.file("notes.txt"), "alpha\nbeta\ngamma\n");
    assert!(h.results()[0].1, "the result is an error");
    assert!(content(h.sent(1).last().unwrap()).contains("did not allow"));
}

#[tokio::test]
async fn always_allow_remembers_a_command_prefix() {
    let replies = vec![
        call("c1", "shell", json!({ "command": "echo one" })),
        call("c2", "shell", json!({ "command": "echo two" })),
        call("c3", "shell", json!({ "command": "echo three; echo four" })),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Count").await;

    let asked = h.permission().await;
    assert_eq!(asked.kind, PermissionKind::Command);
    assert_eq!(asked.command.as_deref(), Some("echo one"));
    assert!(asked.can_always);
    let always = PermissionDecision::AllowAlways {
        prefix: Some("echo".into()),
    };
    h.resolve(&asked, always).await;

    // The second command matches the rule. The third chains commands, so it asks again.
    let chained = h.permission().await;
    assert_eq!(chained.command.as_deref(), Some("echo three; echo four"));
    h.resolve(&chained, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        2
    );

    let outputs: Vec<String> = h
        .results()
        .into_iter()
        .map(|(result, _)| match result {
            ToolResult::Command {
                output, exit_code, ..
            } => {
                assert_eq!(exit_code, Some(0));
                output
            }
            other => panic!("expected command output, got {other:?}"),
        })
        .collect();
    assert!(
        outputs[0].contains("one") && outputs[1].contains("two") && outputs[2].contains("four")
    );
    assert!(h.count(|e| matches!(e, Event::ToolCallOutput { .. })) >= 3);
    assert!(content(h.sent(1).last().unwrap()).contains("[exit code: 0]"));
}

#[tokio::test]
async fn always_allow_for_an_edit_switches_to_accept_edits() {
    let replies = vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "a.txt", "content": "a" }),
        ),
        call(
            "c2",
            "write_file",
            json!({ "path": "b.txt", "content": "b" }),
        ),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Write two files").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::AllowAlways { prefix: None })
        .await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        1
    );
    assert_eq!(
        (h.file("a.txt"), h.file("b.txt")),
        ("a".to_string(), "b".to_string())
    );
    assert_eq!(
        h.snapshot().await.info.permission_mode,
        PermissionMode::AcceptEdits
    );
}

#[tokio::test]
async fn modified_command_runs_instead() {
    let replies = vec![
        call("c1", "shell", json!({ "command": "echo original" })),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Say something").await;
    let asked = h.permission().await;
    let modify = PermissionDecision::Modify {
        command: "echo replaced".into(),
    };
    h.resolve(&asked, modify).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    let ToolResult::Command { output, .. } = h.results().remove(0).0 else {
        panic!("expected command output")
    };
    assert!(
        output.starts_with("[The user changed the command to: echo replaced]\nreplaced"),
        "{output}"
    );
    assert!(!output.contains("original"));
}

#[tokio::test]
async fn plan_mode_refuses_edits_and_commands() {
    let replies = vec![
        Reply::tool_calls(&[
            ("c1", "write_file", r#"{"path":"new.txt","content":"x"}"#),
            ("c2", "shell", r#"{"command":"echo hi"}"#),
            ("c3", "read_file", r#"{"path":"notes.txt"}"#),
        ]),
        Reply::text("Here is the plan."),
    ];
    let mut h = Harness::new(PermissionMode::Plan, replies).await;
    h.send("Plan it").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );
    assert!(!h.project.path().join("new.txt").exists());
    let errors: Vec<bool> = h.results().iter().map(|(_, is_error)| *is_error).collect();
    assert_eq!(errors, [true, true, false]);
    assert!(content(&h.sent(1)[3]).contains("plan mode"));
    assert!(content(&h.sent(0)[0]).contains("- Permission mode: plan"));
}

#[tokio::test]
async fn accept_edits_asks_only_for_commands() {
    let replies = vec![
        call(
            "c1",
            "write_file",
            json!({ "path": "new.txt", "content": "x" }),
        ),
        call("c2", "shell", json!({ "command": "echo hi" })),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::AcceptEdits, replies).await;
    h.send("Go").await;
    let asked = h.permission().await;
    assert_eq!(asked.kind, PermissionKind::Command);
    assert_eq!(h.file("new.txt"), "x", "the edit ran without a question");
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        1
    );
}

#[tokio::test]
async fn paths_outside_the_project_need_permission() {
    let elsewhere = tempfile::tempdir().unwrap();
    let outside = elsewhere.path().join("secret.txt");
    fs::write(&outside, "outside content").unwrap();
    let outside = outside.to_string_lossy().into_owned();
    let replies = vec![
        call("c1", "read_file", json!({ "path": outside })),
        call(
            "c2",
            "write_file",
            json!({ "path": "../escape.txt", "content": "x" }),
        ),
        Reply::text("Done."),
    ];
    // Edits are accepted without asking, but only inside the project.
    let mut h = Harness::new(PermissionMode::AcceptEdits, replies).await;
    h.send("Look around").await;

    let read = h.permission().await;
    assert_eq!(read.kind, PermissionKind::ReadOutside);
    assert_eq!(read.path.as_deref(), Some(outside.as_str()));
    assert!(!read.can_always);
    h.resolve(&read, PermissionDecision::AllowOnce).await;

    let write = h.permission().await;
    assert_eq!(write.kind, PermissionKind::Edit);
    h.resolve(&write, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(content(h.sent(1).last().unwrap()), "outside content");
    assert!(!h
        .project
        .path()
        .parent()
        .unwrap()
        .join("escape.txt")
        .exists());
}

#[tokio::test]
async fn queued_input_is_delivered_after_the_step() {
    let replies = vec![
        call("c1", "shell", json!({ "command": "echo step" })),
        Reply::text("All done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("first").await;
    let asked = h.permission().await;

    // The turn is busy: new input waits in the queue, and can be taken back.
    let second = h.send("second").await.expect("queued");
    let third = h.send("third").await.expect("queued");
    request_ok(
        &h.app,
        Command::CancelQueued {
            session_id: h.session.clone(),
            queue_id: third.clone(),
        },
    )
    .await;
    let queued = h.snapshot().await.queued;
    assert_eq!(queued.len(), 1);
    assert_eq!(
        (queued[0].queue_id.as_str(), queued[0].text.as_str()),
        (second.as_str(), "second")
    );
    assert_eq!(h.mock.requests().len(), 1, "the step was not interrupted");

    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    let sent = h.sent(1);
    let roles: Vec<&str> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
    assert_eq!(content(&sent[4]), "second");
    assert!(!h.mock.requests()[1].body.to_string().contains("third"));

    assert_eq!(h.count(|e| matches!(e, Event::InputQueued { .. })), 2);
    assert_eq!(
        h.count(|e| matches!(e, Event::InputCancelled { queue_id } if *queue_id == third)),
        1
    );
    let delivered = |e: &Event| matches!(e, Event::InputDelivered { queue_id: Some(id), message } if *id == second && message.text == "second");
    assert_eq!(h.count(delivered), 1);
    assert!(h.snapshot().await.queued.is_empty());
}

#[tokio::test]
async fn input_queued_during_the_answer_continues_the_turn() {
    let slow = Reply::Sse {
        lines: vec![
            data(json!({ "content": "Thinking " })),
            data(json!({ "content": "aloud." })),
            finish("stop"),
            usage(10, 2),
            DONE.into(),
        ],
        delay: Duration::from_millis(150),
        cut: false,
    };
    let mut h = Harness::new(
        PermissionMode::Ask,
        vec![slow, Reply::text("Answer to both.")],
    )
    .await;
    h.send("first").await;
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    assert!(h.send("and another thing").await.is_some());

    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::TurnFinished { .. })),
        1,
        "one turn covers both"
    );
    let sent = h.sent(1);
    assert_eq!(content(&sent[2]), "Thinking aloud.");
    assert_eq!(content(&sent[3]), "and another thing");
    assert_eq!(h.snapshot().await.messages.len(), 4);
}

#[tokio::test]
async fn stop_in_the_middle_of_the_stream() {
    let mut lines: Vec<String> = (0..100)
        .map(|n| data(json!({ "content": format!("word{n} ") })))
        .collect();
    lines.extend([finish("stop"), DONE.into()]);
    let slow = Reply::Sse {
        lines,
        delay: Duration::from_millis(50),
        cut: false,
    };
    let mut h = Harness::new(PermissionMode::Ask, vec![slow]).await;
    h.send("Talk for a while").await;
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    let streaming = h.snapshot().await;
    assert_eq!(streaming.info.state, SessionState::Running);
    assert!(streaming.streaming.unwrap().text.starts_with("word0 "));
    let queued = h.send("never mind").await.expect("queued");

    h.stop().await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Stopped);
    h.until(|e| matches!(e, Event::InputCancelled { queue_id } if *queue_id == queued))
        .await;

    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Idle);
    assert!(snapshot.streaming.is_none() && snapshot.queued.is_empty());
    let partial = snapshot.messages.last().unwrap();
    assert_eq!(partial.role, Role::Assistant);
    assert!(partial.text.starts_with("word0 ") && !partial.text.contains("word99"));

    // The session keeps working, and the model sees what it had said.
    h.mock.push(Reply::text("Continuing."));
    assert_eq!(h.send("Go on").await, None);
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    assert!(content(&h.sent(1)[2]).starts_with("word0 "));
}

#[tokio::test]
async fn stop_kills_a_running_command() {
    let replies = vec![call("c1", "shell", json!({ "command": "sleep 60" }))];
    let mut h = Harness::new(PermissionMode::FullAccess, replies).await;
    h.send("Wait a minute").await;
    h.until(|e| matches!(e, Event::ToolCallStarted { .. }))
        .await;
    tokio::time::sleep(Duration::from_millis(700)).await;

    let started = Instant::now();
    h.stop().await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Stopped);
    assert!(started.elapsed() < Duration::from_secs(15));

    let (result, _) = h.results().remove(0);
    assert!(matches!(
        result,
        ToolResult::Command {
            exit_code: None,
            timed_out: false,
            ..
        }
    ));
    assert_eq!(h.mock.requests().len(), 1, "no request after the stop");
    assert_eq!(h.snapshot().await.messages.last().unwrap().role, Role::Tool);
}

#[tokio::test]
async fn stop_while_waiting_for_permission() {
    let replies = vec![Reply::tool_calls(&[
        ("c1", "shell", r#"{"command":"echo one"}"#),
        ("c2", "shell", r#"{"command":"echo two"}"#),
    ])];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Run two commands").await;
    h.permission().await;
    h.stop().await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Stopped);

    // Both calls have a result, so the history stays valid for the next request.
    let results = h.results();
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|(_, is_error)| *is_error));
    let snapshot = h.snapshot().await;
    assert!(snapshot.pending_permission.is_none());
    assert_eq!(snapshot.info.state, SessionState::Idle);
}

#[tokio::test]
async fn session_survives_a_restart() {
    let edit = json!({ "path": "notes.txt", "old_string": "beta", "new_string": "BETA" });
    let replies = vec![Reply::text("Hello there."), call("c1", "edit_file", edit)];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Hi").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    // The core goes down while the second turn waits for an answer.
    h.send("Now edit").await;
    h.permission().await;
    let Harness {
        app,
        events,
        mock,
        session,
        project,
        data,
        ..
    } = h;
    drop((app, events));

    let app = App::open(&data_dir(&data)).unwrap();
    let ResponseData::Sessions { sessions } = request(&app, Command::ListSessions).await else {
        panic!("expected sessions")
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, session);
    assert_eq!(
        sessions[0].state,
        SessionState::Idle,
        "nothing is waiting after a restart"
    );
    assert_eq!(sessions[0].model.as_deref(), Some("mock-model"));

    let get = Command::GetSession {
        session_id: session.clone(),
    };
    let ResponseData::Session { session: snapshot } = request(&app, get).await else {
        panic!("expected a session")
    };
    let texts: Vec<&str> = snapshot.messages.iter().map(|m| m.text.as_str()).collect();
    assert_eq!(texts, ["Hi", "Hello there.", "Now edit", ""]);
    assert_eq!(snapshot.messages[3].tool_calls[0].name, "edit_file");
    assert!(snapshot.pending_permission.is_none());

    // The conversation continues with its history, and the lost call is answered.
    mock.push(Reply::text("Back again."));
    let mut events = app.subscribe();
    let send = Command::SendMessage {
        delivery: None,
        session_id: session.clone(),
        text: "Still there?".into(),
    };
    request(&app, send).await;
    loop {
        let (_, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    let sent = mock.requests()[2].body["messages"]
        .as_array()
        .unwrap()
        .clone();
    let roles: Vec<&str> = sent.iter().map(|m| m["role"].as_str().unwrap()).collect();
    assert_eq!(
        roles,
        [
            "system",
            "user",
            "assistant",
            "user",
            "assistant",
            "tool",
            "user"
        ]
    );
    assert!(content(&sent[5]).contains("interrupted"));
    assert_eq!(content(&sent[6]), "Still there?");
    assert_eq!(
        fs::read_to_string(project.path().join("notes.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );
}

#[tokio::test]
async fn system_message_is_sent_exactly_as_shown() {
    let mut h = Harness::new(PermissionMode::Ask, vec![Reply::text("Привет.")]).await;
    fs::write(
        h.project.path().join("AGENTS.md"),
        "Use tabs.\n\"Quotes\" and \\ stay.\n",
    )
    .unwrap();
    let base = "Ты агент Henia.\n\tСтрока с табом, кавычками \" и символом ✓.";
    request_ok(
        &h.app,
        Command::SetBasePrompt {
            text: Some(base.into()),
        },
    )
    .await;

    let show = Command::GetSystemPrompt {
        session_id: h.session.clone(),
    };
    let ResponseData::SystemPrompt { prompt: before } = request(&h.app, show.clone()).await else {
        panic!("expected a prompt")
    };
    assert_eq!(before.last_sent_sha256, None);
    h.send("Привет").await;
    h.turn_end().await;
    let ResponseData::SystemPrompt { prompt } = request(&h.app, show.clone()).await else {
        panic!("expected a prompt")
    };

    // What the provider received is, byte for byte, what the user is shown.
    let body = &h.mock.requests()[0].body;
    let sent = h.sent(0);
    assert_eq!(content(&sent[0]).as_bytes(), prompt.text.as_bytes());
    assert_eq!(sent.iter().filter(|m| m["role"] == "system").count(), 1);
    assert_eq!(
        prompt.last_sent_sha256.as_deref(),
        Some(prompt.sha256.as_str())
    );
    assert_eq!(prompt.sha256, before.sha256);

    // The text is the visible blocks and nothing else.
    let ids: Vec<&str> = prompt.blocks.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(
        ids.iter()
            .copied()
            .filter(|id| *id != "skills")
            .collect::<Vec<_>>(),
        ["base", "project", "environment"]
    );
    if let Some(skills) = prompt.blocks.iter().find(|b| b.id == "skills") {
        assert!(skills.text.contains("search_skills"));
        assert!(
            !skills.text.contains("SKILL.md"),
            "external skill bodies and paths stay out of the prompt"
        );
    }
    assert_eq!(prompt.blocks[0].text, base);
    assert!(
        prompt.blocks[1].text.contains("Use tabs.") && prompt.blocks[1].text.contains("AGENTS.md")
    );
    let joined: Vec<&str> = prompt.blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(prompt.text, joined.join("\n\n"));
    assert!(prompt.token_estimate > 0);

    // Tools travel in their own field, and Venice is told not to add its own prompt.
    let tools = body["tools"].as_array().unwrap();
    let browser = tools
        .iter()
        .filter(|t| {
            t["function"]["name"]
                .as_str()
                .unwrap()
                .starts_with("browser_")
        })
        .count();
    let eyes = tools
        .iter()
        .filter(|t| {
            let name = t["function"]["name"].as_str().unwrap();
            name.starts_with("app_") || name == "ui_check"
        })
        .count();
    assert_eq!(
        eyes, 1,
        "app_logs; app_open, app_view, app_act and ui_check wait for load_tools"
    );
    let quality = tools
        .iter()
        .filter(|t| {
            let name = t["function"]["name"].as_str().unwrap();
            name.starts_with("visual_") || name.starts_with("board_") || name == "review_feedback"
        })
        .count();
    assert_eq!(
        quality, 7,
        "visual_baseline, visual_compare, review_feedback and the four of the board"
    );
    let hardware = tools
        .iter()
        .filter(|t| {
            let name = t["function"]["name"].as_str().unwrap();
            [
                "serial",
                "firmware",
                "camera",
                "mqtt",
                "devices",
                "simulator",
            ]
            .contains(&name)
        })
        .count();
    assert_eq!(hardware, 0, "the hardware tools wait for load_tools");
    assert_eq!(browser, 0, "so do the browser's");
    assert!(tools.iter().any(|t| t["function"]["name"] == "load_tools"));
    assert_eq!(
        tools.len() - browser - eyes - quality - hardware,
        26,
        "nine tools, delegate, child_sessions, schedule, generate_image, web_fetch, list_secrets, wait_for, ask_owner, merge_queue, my_budget, load_tools, session_footprint, rehearse_delete, project_promises and where_is_my_change, besides the browser's, the app's and the quality tools"
    );
    assert!(!prompt.text.contains("old_string"));
    assert_eq!(
        body["venice_parameters"]["include_venice_system_prompt"],
        false
    );
    let keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        keys,
        [
            "messages",
            "model",
            "stream",
            "stream_options",
            "tools",
            "venice_parameters"
        ]
    );

    // The raw request view shows the same body.
    let last = Command::GetLastRequest {
        session_id: h.session.clone(),
    };
    let ResponseData::LastRequest { request: Some(raw) } = request(&h.app, last).await else {
        panic!("expected the last request")
    };
    assert_eq!(&serde_json::from_str::<Value>(&raw.body).unwrap(), body);
    assert_eq!(raw.url, format!("{}/chat/completions", h.mock.url));

    // Without a custom base prompt the built-in one is used.
    request_ok(&h.app, Command::SetBasePrompt { text: None }).await;
    let ResponseData::SystemPrompt { prompt } = request(&h.app, show).await else {
        panic!("expected a prompt")
    };
    assert!(prompt.text.starts_with("You are Henia"));
    assert_ne!(Some(&prompt.sha256), prompt.last_sent_sha256.as_ref());
}

#[tokio::test]
async fn api_key_is_never_shown() {
    let replies = vec![
        call("c1", "read_file", json!({ "path": "notes.txt" })),
        Reply::Status(401, r#"{"error":"Invalid API key"}"#.into()),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Read it").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Error);

    // The provider gets the key, nobody else does.
    assert_eq!(
        h.mock.requests()[0].authorization,
        Some(format!("Bearer {KEY}"))
    );
    let last = Command::GetLastRequest {
        session_id: h.session.clone(),
    };
    let last = serde_json::to_string(&request(&h.app, last).await).unwrap();
    assert!(last.contains("Bearer ********"));
    let providers = serde_json::to_string(&request(&h.app, Command::ListProviders).await).unwrap();
    assert!(providers.contains(r#""has_api_key":true"#));
    let events = serde_json::to_string(&h.seen).unwrap();
    let snapshot = serde_json::to_string(&h.snapshot().await).unwrap();
    for shown in [&last, &providers, &events, &snapshot] {
        assert!(!shown.contains(KEY), "the key leaked into {shown}");
    }
    // In portable mode the key lives in its own file, not in the database.
    h.app.close().await;
    let mut directories = vec![h.data.path().to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in fs::read_dir(directory).unwrap().flatten() {
            let kind = entry.file_type().unwrap();
            if kind.is_dir() {
                directories.push(entry.path());
                continue;
            }
            assert!(kind.is_file(), "unexpected fixture link or special file");
            let bytes = fs::read(entry.path()).unwrap();
            let holds_key = bytes.windows(KEY.len()).any(|w| w == KEY.as_bytes());
            assert_eq!(
                holds_key,
                entry.path() == h.data.path().join("secrets.json"),
                "{:?}",
                entry.file_name()
            );
        }
    }
}

#[tokio::test]
async fn invalid_arguments_and_unknown_tools_go_back_to_the_model() {
    let replies = vec![
        Reply::tool_calls(&[
            ("c1", "read_file", r#"{"path": "notes"#),
            ("c2", "launch_rockets", "{}"),
            ("c3", "read_file", r#"{"file": "notes.txt"}"#),
        ]),
        call("c4", "read_file", json!({ "path": "notes.txt" })),
        Reply::text("Got it."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Read notes").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    let sent = h.sent(1);
    assert!(content(&sent[3]).contains("not valid JSON"));
    assert!(content(&sent[4]).contains("no tool named `launch_rockets`"));
    assert!(content(&sent[5]).contains("Invalid arguments"));
    // The model sees the arguments it sent, unchanged.
    assert_eq!(
        sent[2]["tool_calls"][0]["function"]["arguments"],
        r#"{"path": "notes"#
    );
    let errors: Vec<bool> = h.results().iter().map(|(_, is_error)| *is_error).collect();
    assert_eq!(errors, [true, true, true, false]);
}

#[tokio::test]
async fn parallel_reads_keep_their_order() {
    let replies = vec![
        Reply::tool_calls(&[
            ("c1", "read_file", r#"{"path":"notes.txt"}"#),
            ("c2", "list_dir", ""),
            ("c3", "grep", r#"{"pattern":"gam+a"}"#),
        ]),
        Reply::text("Done."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    h.send("Look").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    let sent = h.sent(1);
    let ids: Vec<&str> = sent[3..]
        .iter()
        .map(|m| m["tool_call_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["c1", "c2", "c3"]);
    assert_eq!(content(&sent[3]), "alpha\nbeta\ngamma\n");
    assert_eq!(content(&sent[4]), "notes.txt");
    assert_eq!(content(&sent[5]), "notes.txt:3: gamma");
}

#[tokio::test]
async fn plan_updates_reach_the_client() {
    let items = json!({ "items": [
        { "content": "Read the notes", "status": "completed" },
        { "content": "Fix the typo", "status": "in_progress" }
    ] });
    let replies = vec![call("c1", "update_plan", items), Reply::text("Working.")];
    let mut h = Harness::new(PermissionMode::Plan, replies).await;
    h.send("Start").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(
        h.count(|e| matches!(e, Event::PlanUpdated { plan } if plan.len() == 2)),
        1
    );
    let plan = h.snapshot().await.plan;
    assert_eq!(plan[1].content, "Fix the typo");
}

#[tokio::test]
async fn old_tool_output_is_trimmed_when_the_context_fills() {
    let models = json!({ "data": [{ "id": "mock-model", "context_length": 1000 }] });
    let full = |id: &str| {
        Reply::sse(vec![
            data(json!({ "tool_calls": [{
                "index": 0, "id": id,
                "function": { "name": "read_file", "arguments": r#"{"path":"notes.txt"}"# }
            }] })),
            finish("tool_calls"),
            usage(900, 10),
            DONE.into(),
        ])
    };
    let replies = vec![full("c1"), full("c2"), Reply::text("Done.")];
    let mut h = Harness::with_models(PermissionMode::Ask, replies, Some(models)).await;
    h.send("Read it twice").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    assert_eq!(
        h.count(|e| matches!(e, Event::ContextTrimmed { trimmed_results: 1 })),
        1
    );
    // The result of the latest step is kept, the older one gives way.
    assert_eq!(content(&h.sent(1)[3]), "alpha\nbeta\ngamma\n");
    let third = h.sent(2);
    assert!(content(&third[3]).contains("Output removed to save context"));
    assert_eq!(content(&third[5]), "alpha\nbeta\ngamma\n");
    let messages = h.snapshot().await.messages;
    assert!(messages[2].trimmed && !messages[4].trimmed);
    assert!(
        messages[2].tool_result.is_some(),
        "the user still sees the output"
    );
}

#[tokio::test]
async fn provider_errors_end_the_turn_with_a_clear_message() {
    let cut = Reply::Sse {
        lines: vec![data(json!({ "content": "Half an ans" }))],
        delay: Duration::ZERO,
        cut: true,
    };
    let replies = vec![
        Reply::Status(402, r#"{"error":"Insufficient balance"}"#.into()),
        cut,
        Reply::text("Recovered."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;

    // No balance pauses the turn until the user acts; here the user gives up.
    h.send("first").await;
    let paused = h.until(|e| matches!(e, Event::TurnPaused { .. })).await;
    let Event::TurnPaused { wait } = paused else {
        unreachable!()
    };
    assert_eq!(wait.kind, henia_protocol::LimitWaitKind::Balance);
    assert!(wait.message.contains("no balance left") && wait.until.is_none());
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::NeedsBalance);
    assert_eq!(h.mock.requests().len(), 1, "402 is not retried");
    request(
        &h.app,
        Command::CancelWait {
            session_id: h.session.clone(),
        },
    )
    .await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Stopped);

    h.send("second").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Error);
    let cut_off = |e: &Event| matches!(e, Event::Error { message } if message.contains("cut off"));
    assert_eq!(h.count(cut_off), 1);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "Half an ans"
    );

    h.send("third").await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Done);
    assert_eq!(snapshot.info.last_error, None);
}

#[tokio::test]
async fn commands_report_problems_as_messages() {
    let h = Harness::new(PermissionMode::Ask, vec![]).await;
    let missing = Command::GetSession {
        session_id: "nope".into(),
    };
    assert!(h
        .app
        .handle(missing)
        .await
        .unwrap_err()
        .contains("does not exist"));
    let no_folder = Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: None,
        agent_id: None,
        project_path: h
            .project
            .path()
            .join("missing")
            .to_string_lossy()
            .into_owned(),
    };
    assert!(h
        .app
        .handle(no_folder)
        .await
        .unwrap_err()
        .contains("not a folder"));

    // A fresh session inherits the model chosen last, a core without one says what to do.
    let other = tempfile::tempdir().unwrap();
    let app = App::open(&data_dir(&other)).unwrap();
    let create = Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: None,
        agent_id: None,
        project_path: h.project.path().to_string_lossy().into_owned(),
    };
    let ResponseData::Session { session } = request(&app, create.clone()).await else {
        panic!("expected a session")
    };
    let send = Command::SendMessage {
        delivery: None,
        session_id: session.info.id,
        text: "hi".into(),
    };
    assert!(app
        .handle(send)
        .await
        .unwrap_err()
        .contains("Choose a provider"));
    let ResponseData::Session { session } = request(&h.app, create).await else {
        panic!("expected a session")
    };
    assert_eq!(session.info.model.as_deref(), Some("mock-model"));

    let ResponseData::Providers { providers } = request(&app, Command::ListProviders).await else {
        panic!("expected providers")
    };
    assert_eq!(providers[0].kind, ProviderKind::Venice);
    assert_eq!(providers[0].base_url, "https://api.venice.ai/api/v1");
    assert_eq!(
        providers[0].extra_body.as_deref(),
        Some(r#"{"venice_parameters":{"include_venice_system_prompt":false}}"#)
    );
}

#[tokio::test]
async fn always_allow_rules_can_be_listed_and_deleted() {
    let replies = vec![
        call("r1", "shell", json!({ "command": "echo hi" })),
        Reply::text("Once."),
        call("r2", "shell", json!({ "command": "echo hi there" })),
        Reply::text("Twice."),
    ];
    let mut h = Harness::new(PermissionMode::Ask, replies).await;
    let project = h.project.path().to_string_lossy().into_owned();
    h.send("Say hi").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::AllowAlways { prefix: None })
        .await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);

    let list = |project_path: Option<String>| Command::ListPermissionRules { project_path };
    let ResponseData::PermissionRules { rules } =
        request(&h.app, list(Some(project.clone()))).await
    else {
        panic!()
    };
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].project_path.as_str(), rules[0].rule.as_str()),
        (project.as_str(), "echo hi")
    );
    let ResponseData::PermissionRules { rules: all } = request(&h.app, list(None)).await else {
        panic!()
    };
    assert_eq!(all, rules);
    let ResponseData::PermissionRules { rules: other } =
        request(&h.app, list(Some("/elsewhere".into()))).await
    else {
        panic!()
    };
    assert!(other.is_empty());

    // Deleted, the rule no longer allows: the next matching command asks again.
    let delete = Command::DeletePermissionRule {
        project_path: project.clone(),
        rule: "echo hi".into(),
    };
    request(&h.app, delete.clone()).await;
    assert!(
        h.app.handle(delete).await.is_err(),
        "nothing left to delete"
    );
    let ResponseData::PermissionRules { rules } = request(&h.app, list(Some(project))).await else {
        panic!()
    };
    assert!(rules.is_empty());
    h.send("Again").await;
    let asked = h.permission().await;
    assert_eq!(asked.command.as_deref(), Some("echo hi there"));
    h.resolve(&asked, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await.0, TurnEnd::Finished);
}
