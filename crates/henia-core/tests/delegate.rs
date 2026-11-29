//! Subagents, subsessions, sending queued messages now, and usage across a session family,
//! against a scripted provider that answers by model name.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CostSource, CustomAgent, DelegationSettings, Delivery, Event, MessageOrigin,
    PermissionDecision, PermissionMode, ProviderInput, ProviderKind, ResponseData, RunTarget,
    SessionInfo, SessionKind, ToolResult, TurnEnd,
};
use henia_provider::mock::{data, finish, usage, MockServer, Reply, DONE};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Family {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    mock: MockServer,
    parent: String,
    project: TempDir,
    _data: TempDir,
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

fn delegate(tasks: Value) -> Reply {
    call(
        "d1",
        "delegate",
        json!({ "tasks": tasks, "mode": "subagent" }),
    )
}

#[tokio::test]
async fn safequeue_attention_preserves_children_permits_and_waiting_preparation() {
    let mut f = Family::new(
        PermissionMode::FullAccess,
        vec![
            call(
                "d1",
                "delegate",
                json!({"mode":"subsession","tasks":[
                    {"task":"Report then continue","target":"henia:p:child-a"},
                    {"task":"Start after the first child","target":"henia:p:child-b"}
                ]}),
            ),
            Reply::text("Handling attention."),
        ],
    )
    .await;
    f.settings(|s| s.max_concurrent = 1).await;
    f.mock.push_for(
        "child-a",
        call(
            "report",
            "child_sessions",
            json!({"action":"report","text":"SAFEQUEUE_ATTENTION"}),
        ),
    );
    f.mock.push_for("child-a", slow(80, 20));
    f.mock
        .push_for("child-b", Reply::text("Second child completed."));
    f.send(&f.parent.clone(), "Delegate both", None).await;
    let parent = f.parent.clone();
    f.until(|id, e| {
        id == parent && matches!(e, Event::ToolCallFinished { call_id, .. } if call_id == "d1")
    })
    .await;
    let at_yield = f.children().await;
    let lanes = ok(&f.app, Command::GetSubagentQueue).await;
    let result = f.delegate_result();
    let report_id = f
        .seen
        .iter()
        .find_map(|(id, e)| match e {
            Event::InputQueued {
                queue_id,
                origin: Some(MessageOrigin::ChildReport { .. }),
                ..
            } if id == &parent => Some(queue_id.clone()),
            _ => None,
        })
        .unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let children = f.children().await;
            if children.len() == 2
                && children
                    .iter()
                    .all(|c| c.state == henia_protocol::SessionState::Done)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let finished = f.children().await;
    let ResponseData::Session {
        session: parent_snapshot,
    } = ok(
        &f.app,
        Command::GetSession {
            session_id: parent.clone(),
        },
    )
    .await
    else {
        panic!("session")
    };
    f.app.close().await;
    let store = henia_core::store::Store::open(&f._data.path().join("henia.db")).unwrap();
    let history = store.load_events(&parent).unwrap();
    let restored_queue = store.load_queued(&parent).unwrap();
    assert!(!result.1);
    assert_eq!(result.0.matches("SAFEQUEUE_ATTENTION").count(), 0);
    assert!(result.0.contains("queued report"));
    assert_eq!(
        at_yield.len(),
        1,
        "the second preparation must still be waiting"
    );
    assert_eq!(at_yield[0].state, henia_protocol::SessionState::Running);
    let ResponseData::SubagentQueue { lanes } = lanes else {
        panic!("lanes")
    };
    assert!(lanes.iter().any(|l| l.running == 1 && l.waiting.len() == 1));
    assert_eq!(finished.len(), 2);
    assert!(!history
        .iter()
        .any(|e| matches!(&e.event, Event::InputSentNow { .. })));
    assert_eq!(
        history
            .iter()
            .filter(
                |e| matches!(&e.event, Event::InputCancelled {queue_id} if queue_id == &report_id)
            )
            .count(),
        0
    );
    assert_eq!(history.iter().filter(|e| matches!(&e.event, Event::InputDelivered {queue_id: Some(id),..} if id == &report_id)).count(), 1);
    assert!(restored_queue.is_empty());
    assert_eq!(
        parent_snapshot
            .messages
            .iter()
            .filter(|m| matches!(m.origin, Some(MessageOrigin::ChildReport { .. })))
            .count(),
        1
    );
}

#[tokio::test]
async fn safequeue_stop_all_after_finished_parent_turn_cancels_pending_preparation() {
    use futures_util::FutureExt;

    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            call("d1", "delegate", json!({"mode":"subsession","tasks":[
                {"task":"Report then wait for permission","title":"A holding permit","target":"henia:p:child-a"},
                {"task":"Must not start after stop_all","title":"B pending before stop_all","target":"henia:p:child-b"}
            ]})),
            Reply::text("Attention received; this parent turn is finished."),
        ],
    )
    .await;
    f.settings(|s| s.max_concurrent = 1).await;
    f.mock.push_for(
        "child-a",
        call(
            "report",
            "child_sessions",
            json!({"action":"report","text":"STOP_ALL_PENDING_PREPARATION"}),
        ),
    );
    f.mock.push_for(
        "child-a",
        call(
            "held-shell",
            "shell",
            json!({"command":"echo must wait for approval"}),
        ),
    );
    f.mock
        .push_for("child-b", Reply::text("B unexpectedly started."));
    f.mock
        .push_for("child-c", Reply::text("FIFO probe completed."));

    let scenario = std::panic::AssertUnwindSafe(async {
        let parent = f.parent.clone();
        f.send(&parent, "Delegate the original batch", None).await;
        assert_eq!(f.parent_end().await, TurnEnd::Finished);
        assert!(f.delegate_result().0.contains("queued report"));
        // An unresolved permission is the gate, not a delayed SSE response.
        if !f.seen.iter().any(|(id, e)| id != &parent && matches!(e, Event::PermissionRequested { .. })) {
            f.until(|id, e| id != parent && matches!(e, Event::PermissionRequested { .. })).await;
        }
        let before = f.children().await;
        assert_eq!(before.len(), 1, "B must have no Session record before stop_all");
        let first = before[0].id.clone();
        assert_eq!(before[0].model.as_deref(), Some("child-a"));
        let ResponseData::SubagentQueue { lanes: before_lanes } = ok(&f.app, Command::GetSubagentQueue).await else {
            panic!("lanes")
        };
        assert!(before_lanes.iter().any(|l| l.key == "provider:p#1"
            && l.running == 1 && l.waiting == ["B pending before stop_all"]));

        f.mock.push_for("parent", call("control-stop-all", "child_sessions", json!({"action":"stop_all"})));
        // The FIFO probe has its own new batch. Its completion fences the old B ticket.
        f.mock.push_for("parent", call("probe", "delegate", json!({"mode":"subagent","tasks":[
            {"task":"FIFO completion fence","type":"explorer","target":"henia:p:child-c"}
        ]})));
        f.mock.push_for("parent", Reply::text("StopAll and FIFO probe finished."));
        f.send(&parent, "Stop all old children, then run the separate FIFO probe", None).await;
        assert_eq!(f.parent_end().await, TurnEnd::Finished);
        let control = f.seen.iter().find_map(|(id, e)| match e {
            Event::ToolCallFinished { call_id, result: ToolResult::Text { text }, is_error: false }
                if id == &parent && call_id == "control-stop-all" => Some(serde_json::from_str::<Value>(text).unwrap()),
            _ => None,
        }).expect("the real child_sessions stop_all route must finish");
        assert_eq!(control["stop_requested"], json!([first]));
        assert!(f.seen.iter().any(|(id, e)| id == &parent
            && matches!(e, Event::ToolCallFinished { call_id, is_error: false, .. } if call_id == "probe")));
        let children = f.children().await;
        let second_requests = f.mock.requests().iter().filter(|r| r.body["model"] == "child-b").count();
        let probe_requests = f.mock.requests().iter().filter(|r| r.body["model"] == "child-c").count();
        let ResponseData::SubagentQueue { lanes } = ok(&f.app, Command::GetSubagentQueue).await else {
            panic!("lanes")
        };
        (children, second_requests, probe_requests, lanes, control)
    }).catch_unwind().await;
    // Clean up even when a setup assertion fails; the RED assertions run after close.
    f.app.close().await;
    drop(f);
    let (children, second_requests, probe_requests, lanes, control) = match scenario {
        Ok(observed) => observed,
        Err(panic) => std::panic::resume_unwind(panic),
    };
    eprintln!(
        "STOP_ALL_PENDING_OBSERVATION {}",
        json!({
            "children":children.iter().map(|c| json!({"model":c.model,"parent_call_id":c.parent_call_id,"state":c.state})).collect::<Vec<_>>(),
            "second_requests":second_requests,"probe_requests":probe_requests,"lanes":lanes,"control":control
        })
    );
    assert!(probe_requests > 0, "the FIFO fence must actually execute");
    assert!(
        lanes.iter().all(|l| l.running == 0 && l.waiting.is_empty()),
        "no resource slots or pending tickets may remain"
    );
    assert_eq!(
        second_requests, 0,
        "the old coordinator sent B a prompt after stop_all in a new parent turn"
    );
    assert!(
        !children
            .iter()
            .any(|c| c.model.as_deref() == Some("child-b")),
        "the old coordinator created B after stop_all"
    );
    assert_eq!(
        children
            .iter()
            .filter(|c| c.parent_call_id.as_deref() == Some("d1"))
            .count(),
        1
    );
}

#[tokio::test]
async fn safequeue_stop_during_child_creation_never_sends_the_child_prompt() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let model_entered = entered.clone();
    let model_release = release.clone();
    let chat_requests = requests.clone();
    let router = axum::Router::new()
        .route("/models", axum::routing::get(move || {
            let entered = model_entered.clone();
            let release = model_release.clone();
            async move {
                entered.notify_one();
                release.notified().await;
                axum::Json(json!({"data":[{"id":"held-child"}]}))
            }
        }))
        .route("/chat/completions", axum::routing::post(move || {
            let requests = chat_requests.clone();
            async move {
                requests.fetch_add(1, Ordering::SeqCst);
                ([(axum::http::header::CONTENT_TYPE, "text/event-stream")],
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"unexpected\"}}]}\n\ndata: {\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = CancellationToken::new();
    let stopped = shutdown.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, router)
            .with_graceful_shutdown(stopped.cancelled_owned())
            .await
            .unwrap();
    });
    let mut f = Family::new(PermissionMode::FullAccess, vec![call("d1", "delegate", json!({
        "mode":"subsession", "tasks":[{"task":"Must remain unstarted", "target":"henia:held:held-child"}]
    }))]).await;
    ok(
        &f.app,
        Command::SaveProvider {
            provider: ProviderInput {
                id: Some("held".into()),
                name: "Held creation".into(),
                kind: ProviderKind::OpenaiCompatible,
                base_url: format!("http://{address}"),
                api_key: None,
                role: Default::default(),
            },
        },
    )
    .await;
    f.send(&f.parent.clone(), "Hold child creation", None).await;
    let creation_entered = tokio::time::timeout(Duration::from_secs(10), entered.notified()).await;
    ok(
        &f.app,
        Command::Stop {
            session_id: f.parent.clone(),
        },
    )
    .await;
    release.notify_one();
    let end = f.parent_end().await;
    let permits_released = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let ResponseData::SubagentQueue { lanes } = ok(&f.app, Command::GetSubagentQueue).await
            else {
                panic!("lanes")
            };
            if lanes.iter().all(|l| l.running == 0 && l.waiting.is_empty()) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    let children = f.children().await;
    let snapshot = match children.first() {
        Some(child) => Some(
            ok(
                &f.app,
                Command::GetSession {
                    session_id: child.id.clone(),
                },
            )
            .await,
        ),
        None => None,
    };
    f.app.close().await;
    shutdown.cancel();
    server.await.unwrap();
    let store = henia_core::store::Store::open(&f._data.path().join("henia.db")).unwrap();
    let copies: Vec<henia_protocol::Workspace> = store
        .json_setting("workspaces")
        .unwrap()
        .unwrap_or_default();
    assert!(
        creation_entered.is_ok(),
        "the models endpoint must hold actual child creation"
    );
    assert_eq!(end, TurnEnd::Stopped);
    assert!(permits_released.is_ok());
    assert_eq!(children.len(), 1);
    assert_eq!(
        requests.load(Ordering::SeqCst),
        0,
        "no child completion request after Stop"
    );
    let Some(ResponseData::Session { session }) = snapshot else {
        panic!("child snapshot")
    };
    assert!(session.messages.is_empty(), "no child prompt after Stop");
    assert_eq!(session.info.state, henia_protocol::SessionState::Idle);
    assert!(copies
        .iter()
        .any(|w| Some(&w.id) == session.info.workspace_id.as_ref()
            && w.session_id.as_deref() == Some(session.info.id.as_str())
            && std::path::Path::new(&w.path).join("notes.txt").exists()));
}

#[tokio::test]
async fn safequeue_stop_after_attention_cancels_waiting_start_but_preserves_running_child() {
    let mut f = Family::new(
        PermissionMode::FullAccess,
        vec![
            call(
                "d1",
                "delegate",
                json!({"mode":"subsession","tasks":[
                    {"task":"Report then continue","target":"henia:p:child-a"},
                    {"task":"Never start after parent Stop","target":"henia:p:child-b"}
                ]}),
            ),
            slow(200, 20),
        ],
    )
    .await;
    f.settings(|s| s.max_concurrent = 1).await;
    f.mock.push_for(
        "child-a",
        call(
            "report",
            "child_sessions",
            json!({"action":"report","text":"stop checkpoint"}),
        ),
    );
    f.mock.push_for("child-a", slow(100, 20));
    f.mock.push_for("child-b", Reply::text("Should not start."));
    f.send(&f.parent.clone(), "Delegate both", None).await;
    let parent = f.parent.clone();
    f.until(|id, e| {
        id == parent && matches!(e, Event::ToolCallFinished {call_id,..} if call_id == "d1")
    })
    .await;
    ok(&f.app, Command::Stop { session_id: parent }).await;
    let end = f.parent_end().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if f.children()
                .await
                .iter()
                .all(|c| c.state == henia_protocol::SessionState::Done)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let children = f.children().await;
    let child_b_requests = f
        .mock
        .requests()
        .iter()
        .filter(|r| r.body["model"] == "child-b")
        .count();
    f.app.close().await;
    assert_eq!(end, TurnEnd::Stopped);
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].state, henia_protocol::SessionState::Done);
    assert_eq!(child_b_requests, 0);
}

#[tokio::test]
async fn safequeue_two_reports_are_normal_inputs_once_and_never_copied_into_tool_result() {
    let mut f = Family::new(
        PermissionMode::FullAccess,
        vec![
            call(
                "d1",
                "delegate",
                json!({"mode":"subsession","tasks":[
                    {"task":"First report","target":"henia:p:child-a"},
                    {"task":"Second report","target":"henia:p:child-b"}
                ]}),
            ),
            slow(80, 20),
            Reply::text("Both reports handled."),
        ],
    )
    .await;
    f.settings(|s| s.max_concurrent = 2).await;
    for (model, text) in [
        ("child-a", "FIRST_REPORT_BODY"),
        ("child-b", "SECOND_REPORT_BODY"),
    ] {
        f.mock.push_for(
            model,
            call(
                "report",
                "child_sessions",
                json!({"action":"report","text":text}),
            ),
        );
        f.mock.push_for(model, slow(100, 20));
    }
    f.send(&f.parent.clone(), "Delegate both", None).await;
    let end = f.parent_end().await;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let children = f.children().await;
            if children.len() == 2
                && children
                    .iter()
                    .all(|c| c.state == henia_protocol::SessionState::Done)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let result = f.delegate_result();
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: f.parent.clone(),
        },
    )
    .await
    else {
        panic!("session")
    };
    f.app.close().await;
    assert_eq!(end, TurnEnd::Finished);
    assert!(!result.1);
    assert!(!result.0.contains("FIRST_REPORT_BODY"));
    assert!(!result.0.contains("SECOND_REPORT_BODY"));
    for text in ["FIRST_REPORT_BODY", "SECOND_REPORT_BODY"] {
        assert_eq!(
            session
                .messages
                .iter()
                .filter(
                    |m| matches!(m.origin, Some(MessageOrigin::ChildReport { .. }))
                        && m.text.contains(text)
                )
                .count(),
            1
        );
    }
    assert_eq!(session.history.iter().filter(|h| matches!(&h.event,Event::InputDelivered {message,..} if matches!(message.origin,Some(MessageOrigin::ChildReport {..})))).count(),2);
    assert!(!session.history.iter().any(|h| matches!(
        h.event,
        Event::InputCancelled { .. } | Event::InputSentNow { .. }
    )));
}

#[tokio::test]
async fn default_delegation_creates_a_persistent_isolated_subsession() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            call(
                "d1",
                "delegate",
                json!({ "tasks": [{ "task": "Say hi", "target": "henia:p:child-a" }] }),
            ),
            Reply::text("Done."),
        ],
    )
    .await;
    f.mock.push_for("child-a", Reply::text("Hello."));
    f.send(&f.parent.clone(), "Delegate", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let child = f.children().await.remove(0);
    assert_eq!(child.kind, SessionKind::Subsession);
    assert!(child.workspace_id.is_some());
    assert_ne!(std::path::Path::new(&child.project_path), f.project.path());
    assert!(std::path::Path::new(&child.project_path)
        .join("notes.txt")
        .exists());
    assert!(f.delegate_result().0.contains("Hello."));
}

#[tokio::test]
async fn the_user_can_choose_subagents_as_the_default() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            call(
                "d1",
                "delegate",
                json!({ "tasks": [{ "task": "Say hi", "target": "henia:p:child-a" }] }),
            ),
            Reply::text("Done."),
        ],
    )
    .await;
    f.settings(|s| s.mode = henia_protocol::DelegationMode::Subagent)
        .await;
    f.mock.push_for("child-a", Reply::text("Hello."));
    f.send(&f.parent.clone(), "Delegate", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let child = f.children().await.remove(0);
    assert_eq!(child.kind, SessionKind::Subagent);
    assert!(child.workspace_id.is_none());
    assert_eq!(std::path::Path::new(&child.project_path), f.project.path());
}

/// A text answer streamed slowly, word by word.
fn slow(words: usize, delay_ms: u64) -> Reply {
    let mut lines: Vec<String> = (0..words)
        .map(|n| data(json!({ "content": format!("w{n} ") })))
        .collect();
    lines.extend([finish("stop"), usage(10, 2), DONE.into()]);
    Reply::Sse {
        lines,
        delay: Duration::from_millis(delay_ms),
        cut: false,
    }
}

fn mock_agent() -> String {
    env!("CARGO_BIN_EXE_mock_acp").to_string()
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Family {
    async fn new(mode: PermissionMode, parent_replies: Vec<Reply>) -> Self {
        let mock = MockServer::start(parent_replies).await;
        mock.set_models(json!({ "data": [
            { "id": "parent" },
            { "id": "child-a", "model_spec": { "pricing": { "input": { "usd": 1.0 }, "output": { "usd": 2.0 } } } },
            { "id": "child-b" }, { "id": "child-c" }
        ] }));
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\n").unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        let provider = ProviderInput {
            id: Some("p".into()),
            name: "Mock".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: None,
            role: Default::default(),
        };
        ok(&app, Command::SaveProvider { provider }).await;
        let agent = CustomAgent {
            id: "mock".into(),
            name: "Mock agent".into(),
            command: mock_agent(),
            args: Vec::new(),
        };
        ok(&app, Command::SaveCustomAgent { agent }).await;
        let create = Command::CreateSession {
            group_id: None,
            project_path: project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "parent".into(),
            }),
        };
        let ResponseData::Session { session } = ok(&app, create).await else {
            panic!("expected a session")
        };
        let parent = session.info.id;
        let set_mode = Command::SetPermissionMode {
            session_id: parent.clone(),
            mode,
        };
        ok(&app, set_mode).await;
        Self {
            app,
            events,
            seen: Vec::new(),
            mock,
            parent,
            project,
            _data: data,
        }
    }

    async fn settings(&self, change: impl FnOnce(&mut DelegationSettings)) {
        let ResponseData::DelegationSettings { mut settings, .. } = ok(
            &self.app,
            Command::GetDelegationSettings { project_path: None },
        )
        .await
        else {
            panic!("expected settings")
        };
        change(&mut settings);
        let set = Command::SetDelegationSettings {
            project_path: None,
            settings,
        };
        ok(&self.app, set).await;
    }

    async fn send(&self, session: &str, text: &str, delivery: Option<Delivery>) -> Option<String> {
        let command = Command::SendMessage {
            session_id: session.into(),
            text: text.into(),
            delivery,
        };
        match ok(&self.app, command).await {
            ResponseData::MessageAccepted { queue_id } => queue_id,
            other => panic!("unexpected response {other:?}"),
        }
    }

    /// Waits for an event of any session in the family.
    async fn until(&mut self, wanted: impl Fn(&str, &Event) -> bool) -> (String, Event) {
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), self.events.recv())
                .await
                .expect("timed out waiting for an event")
                .expect("event channel closed");
            self.seen.push((id.clone(), event.clone()));
            if wanted(&id, &event) {
                return (id, event);
            }
        }
    }

    async fn parent_end(&mut self) -> TurnEnd {
        let parent = self.parent.clone();
        match self
            .until(|id, e| id == parent && matches!(e, Event::TurnFinished { .. }))
            .await
            .1
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    async fn children(&self) -> Vec<SessionInfo> {
        let ResponseData::Sessions { sessions } = ok(&self.app, Command::ListSessions).await else {
            panic!("expected sessions")
        };
        let mut children: Vec<SessionInfo> = sessions
            .into_iter()
            .filter(|s| s.parent_id.as_deref() == Some(&self.parent))
            .collect();
        children.sort_by_key(|s| s.created_at);
        children
    }

    /// The delegate result the parent received.
    fn delegate_result(&self) -> (String, bool) {
        self.seen
            .iter()
            .find_map(|(id, e)| match e {
                Event::ToolCallFinished {
                    call_id,
                    result: ToolResult::Text { text },
                    is_error,
                } if *id == self.parent && call_id == "d1" => Some((text.clone(), *is_error)),
                _ => None,
            })
            .expect("no delegate result")
    }

    /// Messages of the n-th chat request for `model`.
    fn sent(&self, model: &str, n: usize) -> Vec<Value> {
        let requests: Vec<_> = self
            .mock
            .requests()
            .into_iter()
            .filter(|r| r.body["model"] == model)
            .collect();
        let mut messages = requests[n].body["messages"].as_array().unwrap().clone();
        // The budget line closes a request when there is one: it is not the conversation.
        if messages
            .last()
            .is_some_and(|m| content(m).starts_with("[Henia status"))
        {
            messages.pop();
        }
        messages
    }
}

fn content(message: &Value) -> String {
    message["content"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn subagent_runs_on_its_own_model_and_reports_back() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            delegate(
                json!([{ "task": "Say hi", "title": "Greeter", "target": "henia:p:child-a" }]),
            ),
            Reply::text("All done."),
        ],
    )
    .await;
    f.mock
        .push_for("child-a", Reply::text("Hi from the child."));
    f.send(&f.parent.clone(), "Delegate it", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    let (result, is_error) = f.delegate_result();
    assert!(!is_error);
    assert!(
        result.contains("Greeter") && result.contains("Hi from the child."),
        "{result}"
    );
    let children = f.children().await;
    assert_eq!(children.len(), 1);
    let child = &children[0];
    assert_eq!((child.kind, child.depth), (SessionKind::Subagent, 1));
    assert_eq!(child.model.as_deref(), Some("child-a"));
    assert_eq!(child.parent_call_id.as_deref(), Some("d1"));
    assert_eq!(child.agent_type.as_deref(), Some("general"));
    assert_eq!(child.title, "Greeter");
    assert_eq!(content(&f.sent("child-a", 0)[1]), "Say hi");
    // The parent's next request carries the report.
    assert!(content(f.sent("parent", 1).last().unwrap()).contains("Hi from the child."));

    // The subagent can be kept as a subsession.
    ok(
        &f.app,
        Command::PromoteSubagent {
            session_id: child.id.clone(),
        },
    )
    .await;
    assert_eq!(f.children().await[0].kind, SessionKind::Subsession);
}

#[tokio::test]
async fn parallel_subagents_one_failing_and_usage_of_the_family() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            delegate(json!([
                { "task": "A", "target": "henia:p:child-a" },
                { "task": "B", "target": "henia:p:child-b" },
                { "task": "C", "target": "henia:p:child-c" }
            ])),
            Reply::text("Summary."),
        ],
    )
    .await;
    f.mock.push_for("child-a", slow(3, 50));
    f.mock.push_for("child-b", Reply::text("B done."));
    f.mock.push_for(
        "child-c",
        Reply::Status(400, r#"{"error":"no such model"}"#.into()),
    );
    f.send(&f.parent.clone(), "Go", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    let (result, is_error) = f.delegate_result();
    assert!(!is_error, "one failure does not fail the others");
    assert!(
        result.contains("w0 w1 w2") && result.contains("B done."),
        "{result}"
    );
    assert!(
        result.contains("Failed") && result.contains("no such model"),
        "{result}"
    );
    let models: Vec<Option<String>> = f.children().await.into_iter().map(|c| c.model).collect();
    assert_eq!(models.len(), 3);

    // Usage: two parent requests and two successful children.
    let ResponseData::Usage { report } = ok(
        &f.app,
        Command::GetUsage {
            session_id: Some(f.parent.clone()),
        },
    )
    .await
    else {
        panic!("expected usage")
    };
    assert_eq!(report.total.requests, 4);
    assert_eq!(report.by_session.len(), 3);
    // Only child-a has prices; the others are unknown, not free.
    assert_eq!(report.total.unknown_cost_requests, 3);
    assert!((report.total.cost_usd - (10.0 * 1.0 + 2.0 * 2.0) / 1_000_000.0).abs() < 1e-12);
    let a = report.by_model.iter().find(|g| g.key == "child-a").unwrap();
    assert_eq!(a.totals.unknown_cost_requests, 0);
    let recorded = f.seen.iter().any(|(_, e)| {
        matches!(e, Event::UsageRecorded { record, root_session_id, .. }
            if record.model.as_deref() == Some("child-a") && record.cost_source == CostSource::Prices && *root_session_id == f.parent)
    });
    assert!(recorded);
}

#[tokio::test]
async fn default_target_comes_from_the_settings() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![delegate(json!([{ "task": "Check" }])), Reply::text("Done.")],
    )
    .await;
    f.settings(|s| {
        s.subagent_target = RunTarget::Henia {
            provider_id: "p".into(),
            model: "child-b".into(),
        }
    })
    .await;
    f.mock.push_for("child-b", Reply::text("Checked."));
    f.send(&f.parent.clone(), "Go", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    assert_eq!(f.children().await[0].model.as_deref(), Some("child-b"));
    assert!(f.delegate_result().0.contains("Checked."));
}

#[tokio::test]
async fn subagent_on_an_external_agent() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            delegate(json!([{ "task": "hello", "target": "agent:mock:smart" }])),
            Reply::text("Done."),
        ],
    )
    .await;
    f.send(&f.parent.clone(), "Ask the agent", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let (result, is_error) = f.delegate_result();
    assert!(!is_error && result.contains("Hello there."), "{result}");
    let child = &f.children().await[0];
    assert_eq!(child.engine.agent_id.as_deref(), Some("mock"));
    assert_eq!(child.model.as_deref(), Some("smart"));
}

#[tokio::test]
async fn subsession_runs_on_another_engine_and_model() {
    let mut f = Family::new(PermissionMode::Ask, vec![]).await;
    let create = Command::CreateSession {
        group_id: None,
        project_path: f.project.path().to_string_lossy().into_owned(),
        agent_id: None,
        parent_id: Some(f.parent.clone()),
        target: Some(RunTarget::Agent {
            agent_id: "mock".into(),
            model: Some("smart".into()),
        }),
    };
    let ResponseData::Session { session } = ok(&f.app, create).await else {
        panic!("expected a session")
    };
    let child = session.info.id.clone();
    assert_eq!(session.info.kind, SessionKind::Subsession);
    // Sent at once: the first turn must already run on the model asked for.
    f.send(&child, "which model", None).await;
    let (_, end) = f
        .until(|sid, e| sid == child && matches!(e, Event::TurnFinished { .. }))
        .await;
    assert!(matches!(
        end,
        Event::TurnFinished {
            reason: TurnEnd::Finished,
            ..
        }
    ));
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: child.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    let answer = session
        .messages
        .iter()
        .rev()
        .find(|m| m.role == henia_protocol::Role::Assistant)
        .map(|m| m.text.clone())
        .unwrap_or_default();
    assert_eq!(
        answer, "model: smart",
        "the first turn ran on the model asked for"
    );
    let info = &f.children().await[0];
    assert_eq!(
        info.engine.agent_id.as_deref(),
        Some("mock"),
        "another engine"
    );
    assert_eq!(info.model.as_deref(), Some("smart"), "another model");
    // The parent runs on Henia's own engine.
    let parent = f
        .app
        .handle(Command::GetSession {
            session_id: f.parent.clone(),
        })
        .await
        .unwrap();
    let ResponseData::Session { session } = parent else {
        panic!()
    };
    assert!(session.info.engine.agent_id.is_none());
}

#[tokio::test]
async fn depth_and_concurrency_limits() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            delegate(json!([
                { "task": "first", "target": "henia:p:child-a" },
                { "task": "second", "target": "henia:p:child-b" }
            ])),
            Reply::text("Done."),
        ],
    )
    .await;
    f.settings(|s| {
        s.max_depth = 1;
        s.max_concurrent = 1;
    })
    .await;
    // The first child tries to start its own child, which is one level too deep.
    f.mock.push_for(
        "child-a",
        delegate(json!([{ "task": "deeper", "target": "henia:p:child-c" }])),
    );
    f.mock.push_for("child-a", Reply::text("Did it myself."));
    f.mock.push_for("child-b", Reply::text("Second done."));
    f.send(&f.parent.clone(), "Go", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    let deep_refused = f.sent("child-a", 1).last().map(content).unwrap();
    assert!(
        deep_refused.contains("nested 1 levels deep at most"),
        "{deep_refused}"
    );
    let children = f.children().await;
    assert_eq!(children.len(), 2, "no grandchild was created");
    // With one at a time, the second child is created only after the first has finished.
    let first_done = f
        .seen
        .iter()
        .position(|(id, e)| *id == children[0].id && matches!(e, Event::TurnFinished { .. }))
        .unwrap();
    let second_created = f
        .seen
        .iter()
        .position(|(id, e)| *id == children[1].id && matches!(e, Event::SessionUpdated { .. }))
        .unwrap();
    assert!(second_created > first_done);
}

#[tokio::test]
async fn stopping_the_parent_stops_its_children() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![delegate(
            json!([{ "task": "talk", "target": "henia:p:child-a" }]),
        )],
    )
    .await;
    f.mock.push_for("child-a", slow(200, 50));
    f.send(&f.parent.clone(), "Go", None).await;
    let parent = f.parent.clone();
    let (child, _) = f
        .until(|id, e| *id != parent && matches!(e, Event::TextDelta { .. }))
        .await;
    ok(
        &f.app,
        Command::Stop {
            session_id: f.parent.clone(),
        },
    )
    .await;
    f.until(|id, e| {
        *id == child
            && matches!(
                e,
                Event::TurnFinished {
                    reason: TurnEnd::Stopped,
                    ..
                }
            )
    })
    .await;
    assert_eq!(f.parent_end().await, TurnEnd::Stopped);
}

#[tokio::test]
async fn stopping_the_parent_keeps_a_persistent_subsession_running() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![call(
            "d1",
            "delegate",
            json!({ "tasks": [{ "task": "Continue independently", "target": "henia:p:child-a" }] }),
        )],
    )
    .await;
    f.mock.push_for("child-a", slow(100, 15));
    f.send(&f.parent.clone(), "Go", None).await;
    let parent = f.parent.clone();
    let (child, _) = f
        .until(|id, e| *id != parent && matches!(e, Event::TextDelta { .. }))
        .await;
    ok(&f.app, Command::Stop { session_id: parent }).await;
    assert_eq!(f.parent_end().await, TurnEnd::Stopped);
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: child.clone(),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    assert_eq!(session.info.kind, SessionKind::Subsession);
    assert_eq!(session.info.state, henia_protocol::SessionState::Running);
    f.until(|id, e| {
        *id == child
            && matches!(
                e,
                Event::TurnFinished {
                    reason: TurnEnd::Finished,
                    ..
                }
            )
    })
    .await;
}

#[tokio::test]
async fn a_parent_can_resume_an_existing_child_without_creating_another_copy() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::CreateSession {
            group_id: None,
            project_path: f.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: Some(f.parent.clone()),
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "child-a".into(),
            }),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    let id = session.info.id;
    let path = session.info.project_path;
    f.mock.push_for(
        "parent",
        call(
            "control",
            "child_sessions",
            json!({"action":"resume","session_id":id,"text":"Continue the existing task"}),
        ),
    );
    f.mock.push_for("parent", Reply::text("Child resumed."));
    f.mock.push_for("child-a", Reply::text("Continued."));
    f.send(&f.parent.clone(), "Resume child", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let children = f.children().await;
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, id);
    assert_eq!(children[0].project_path, path);
    let ResponseData::Session { session } =
        ok(&f.app, Command::GetSession { session_id: id }).await
    else {
        panic!("expected child")
    };
    assert!(session
        .messages
        .iter()
        .any(|m| m.text == "Continue the existing task"));
}

#[tokio::test]
async fn child_control_cannot_address_the_parent_itself() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    f.mock.push_for(
        "parent",
        call(
            "control",
            "child_sessions",
            json!({"action":"stop","session_id":f.parent}),
        ),
    );
    f.mock.push_for("parent", Reply::text("Refused."));
    f.send(
        &f.parent.clone(),
        "Stop a session outside the child scope",
        None,
    )
    .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    assert!(f.seen.iter().any(|(_,e)| matches!(e, Event::ToolCallFinished {call_id,is_error:true,..} if call_id == "control")));
}

#[tokio::test]
async fn parent_can_preview_and_delete_a_child_without_deleting_the_original_project() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::CreateSession {
            group_id: None,
            project_path: f.project.path().display().to_string(),
            agent_id: None,
            parent_id: Some(f.parent.clone()),
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "child-a".into(),
            }),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    let id = session.info.id;
    f.mock.push_for(
        "parent",
        call(
            "preview",
            "child_sessions",
            json!({"action":"preview_delete","session_id":id}),
        ),
    );
    f.mock.push_for(
        "parent",
        call(
            "delete",
            "child_sessions",
            json!({"action":"delete","session_id":id}),
        ),
    );
    f.mock.push_for("parent", Reply::text("Deleted the child."));
    f.send(&f.parent.clone(), "Delete this child at my request", None)
        .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    assert!(f.children().await.is_empty());
    assert_eq!(
        fs::read_to_string(f.project.path().join("notes.txt")).unwrap(),
        "alpha\n"
    );
    assert!(!f.seen.iter().any(|(_,e)| matches!(e, Event::ToolCallFinished { call_id, is_error:true, .. } if call_id == "preview" || call_id == "delete")));
}

#[tokio::test]
async fn resuming_children_respects_capacity_and_cancels_queued_starts() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    f.settings(|s| s.max_concurrent = 1).await;
    let mut ids = Vec::new();
    for model in ["child-a", "child-b"] {
        let ResponseData::Session { session } = ok(
            &f.app,
            Command::CreateSession {
                group_id: None,
                project_path: f.project.path().display().to_string(),
                agent_id: None,
                parent_id: Some(f.parent.clone()),
                target: Some(RunTarget::Henia {
                    provider_id: "p".into(),
                    model: model.into(),
                }),
            },
        )
        .await
        else {
            panic!("expected child")
        };
        ids.push(session.info.id);
    }
    f.mock.push_for("child-a", slow(1000, 10));
    f.mock.push_for("child-b", Reply::text("Continued."));
    for (n, id) in ids.iter().enumerate() {
        f.mock.push_for(
            "parent",
            call(
                &format!("resume-{n}"),
                "child_sessions",
                json!({"action":"resume","session_id":id,"text":"Continue"}),
            ),
        );
    }
    f.send(&f.parent.clone(), "Resume both", None).await;
    f.until(|_, e| matches!(e, Event::ToolCallOutput { call_id, .. } if call_id == "resume-1"))
        .await;
    let ResponseData::SubagentQueue { lanes } = ok(&f.app, Command::GetSubagentQueue).await else {
        panic!()
    };
    assert!(lanes.iter().any(|l| l.running == 1 && l.waiting.len() == 1));
    ok(
        &f.app,
        Command::Stop {
            session_id: f.parent.clone(),
        },
    )
    .await;
    assert_eq!(f.parent_end().await, TurnEnd::Stopped);
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: ids[1].clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(
        session.messages.is_empty(),
        "a cancelled start must not send the prompt later"
    );
    ok(
        &f.app,
        Command::Stop {
            session_id: ids[0].clone(),
        },
    )
    .await;
    f.until(|id, e| *id == ids[0] && matches!(e, Event::TurnFinished { .. }))
        .await;
    f.mock.push_for("parent", call("resume-again", "child_sessions", json!({"action":"resume","session_id":ids[1],"text":"Continue after the queue was cancelled"})));
    f.mock.push_for("parent", Reply::text("Resumed."));
    f.send(&f.parent.clone(), "Resume the second child", None)
        .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: ids[1].clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(session
        .messages
        .iter()
        .any(|m| m.text == "Continue after the queue was cancelled"));
}

#[tokio::test]
async fn parent_stop_all_stops_its_children_and_leaves_other_sessions_running() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    let mut children = Vec::new();
    for (model, parent_id) in [
        ("child-a", Some(f.parent.clone())),
        ("child-b", Some(f.parent.clone())),
        ("child-c", None),
    ] {
        let ResponseData::Session { session } = ok(
            &f.app,
            Command::CreateSession {
                group_id: None,
                project_path: f.project.path().to_string_lossy().into_owned(),
                agent_id: None,
                parent_id,
                target: Some(RunTarget::Henia {
                    provider_id: "p".into(),
                    model: model.into(),
                }),
            },
        )
        .await
        else {
            panic!("expected session")
        };
        f.mock.push_for(model, slow(1000, 10));
        let id = session.info.id;
        f.send(&id, "Keep working", None).await;
        f.until(|sid, e| *sid == id && matches!(e, Event::TextDelta { .. }))
            .await;
        children.push(id);
    }
    f.mock.push_for(
        "parent",
        call("control", "child_sessions", json!({"action":"stop_all"})),
    );
    f.mock.push_for("parent", Reply::text("Stopped children."));
    f.send(&f.parent.clone(), "Stop my children", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    for id in &children[..2] {
        let ResponseData::Session { session } = ok(
            &f.app,
            Command::GetSession {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!("expected session")
        };
        assert_ne!(session.info.state, henia_protocol::SessionState::Running);
    }
    let foreign = children.last().unwrap();
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: foreign.clone(),
        },
    )
    .await
    else {
        panic!("expected session")
    };
    assert_eq!(session.info.state, henia_protocol::SessionState::Running);
    f.mock.push_for(
        "parent",
        call(
            "foreign",
            "child_sessions",
            json!({"action":"stop","session_id":foreign}),
        ),
    );
    f.mock.push_for("parent", Reply::text("Refused."));
    f.send(&f.parent.clone(), "Try another family", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    assert!(f.seen.iter().any(|(_,e)| matches!(e, Event::ToolCallFinished {call_id,is_error:true,..} if call_id == "foreign")));
    ok(
        &f.app,
        Command::Stop {
            session_id: foreign.clone(),
        },
    )
    .await;
}

#[tokio::test]
async fn parent_restart_preserves_child_identity_history_and_project() {
    let mut f = Family::new(PermissionMode::FullAccess, vec![]).await;
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::CreateSession {
            group_id: None,
            project_path: f.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: Some(f.parent.clone()),
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "child-a".into(),
            }),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    let id = session.info.id;
    let project = session.info.project_path;
    f.mock.push_for("child-a", slow(1000, 10));
    f.mock.push_for("child-a", Reply::text("Restarted."));
    f.send(&id, "Original task", None).await;
    f.until(|sid, e| *sid == id && matches!(e, Event::TextDelta { .. }))
        .await;
    f.mock.push_for(
        "parent",
        call(
            "restart",
            "child_sessions",
            json!({"action":"restart","session_id":id,"text":"Continue after restart"}),
        ),
    );
    f.mock.push_for("parent", Reply::text("Restart requested."));
    f.send(&f.parent.clone(), "Restart the existing child", None)
        .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: id.clone(),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    assert_eq!(session.info.id, id);
    assert_eq!(session.info.project_path, project);
    assert_eq!(f.children().await.len(), 1);
    assert!(session.messages.iter().any(|m| m.text == "Original task"));
    assert!(session
        .messages
        .iter()
        .any(|m| m.text == "Continue after restart"));
    assert!(!f.seen.iter().any(|(_,e)| matches!(e, Event::ToolCallFinished {call_id,is_error:true,..} if call_id == "restart")));
}

#[tokio::test]
async fn subagent_asks_permission_under_its_own_name() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            delegate(json!([{ "task": "run", "title": "Runner", "target": "henia:p:child-a" }])),
            Reply::text("Done."),
        ],
    )
    .await;
    f.mock.push_for(
        "child-a",
        call("c1", "shell", json!({ "command": "echo from child" })),
    );
    f.mock.push_for("child-a", Reply::text("Ran it."));
    f.send(&f.parent.clone(), "Go", None).await;
    let (child, event) = f
        .until(|_, e| matches!(e, Event::PermissionRequested { .. }))
        .await;
    assert_ne!(child, f.parent, "the request comes from the child session");
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    let resolve = Command::ResolvePermission {
        session_id: child,
        request_id: request.request_id,
        decision: PermissionDecision::AllowOnce,
    };
    ok(&f.app, resolve).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    assert!(f.delegate_result().0.contains("Ran it."));
}

#[tokio::test]
async fn parallel_subagents_cannot_change_the_same_file() {
    let mut f = Family::new(
        PermissionMode::FullAccess,
        vec![
            delegate(json!([
                { "task": "one", "target": "henia:p:child-a" },
                { "task": "two", "target": "henia:p:child-b" }
            ])),
            Reply::text("Done."),
        ],
    )
    .await;
    for model in ["child-a", "child-b"] {
        f.mock.push_for(
            model,
            call(
                "w",
                "write_file",
                json!({ "path": "notes.txt", "content": model }),
            ),
        );
        f.mock.push_for(model, Reply::text("Finished."));
    }
    f.send(&f.parent.clone(), "Go", None).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let conflicts: Vec<&ToolResult> = f
        .seen
        .iter()
        .filter_map(|(_, e)| match e {
            Event::ToolCallFinished {
                call_id,
                result,
                is_error: true,
            } if call_id == "w" => Some(result),
            _ => None,
        })
        .collect();
    assert_eq!(conflicts.len(), 1, "exactly one of the two is refused");
    let ToolResult::Text { text } = conflicts[0] else {
        panic!("expected text")
    };
    assert!(text.contains("being changed by another subagent"), "{text}");
    let written = fs::read_to_string(f.project.path().join("notes.txt")).unwrap();
    assert!(written == "child-a" || written == "child-b");
}

#[tokio::test]
async fn send_now_cuts_the_stream_and_keeps_the_partial_answer() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![slow(200, 30), Reply::text("Noted.")],
    )
    .await;
    f.mock.set_models(json!({ "data": [{ "id": "parent" }] }));
    let parent = f.parent.clone();
    f.send(&parent, "Talk", None).await;
    f.until(|id, e| *id == parent && matches!(e, Event::TextDelta { .. }))
        .await;
    let queued = f
        .send(&parent, "Also this", Some(Delivery::Now))
        .await
        .unwrap();
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    assert!(f
        .seen
        .iter()
        .any(|(_, e)| matches!(e, Event::InputSentNow { queue_id } if *queue_id == queued)));
    let second = f.sent("parent", 1);
    let partial = content(&second[second.len() - 2]);
    assert!(
        partial.starts_with("w0 ") && !partial.contains("w199"),
        "{partial}"
    );
    assert_eq!(content(second.last().unwrap()), "Also this");
}

#[tokio::test]
async fn send_now_lets_the_running_call_finish_and_skips_the_rest() {
    let calls = Reply::tool_calls(&[
        ("c1", "shell", r#"{"command":"sleep 2"}"#),
        ("c2", "shell", r#"{"command":"echo never"}"#),
    ]);
    let mut f = Family::new(PermissionMode::FullAccess, vec![calls, Reply::text("Ok.")]).await;
    let parent = f.parent.clone();
    f.send(&parent, "Work", None).await;
    f.until(|id, e| {
        *id == parent && matches!(e, Event::ToolCallStarted { call_id, .. } if call_id == "c2")
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    f.send(&parent, "Stop after this one", Some(Delivery::Now))
        .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    let results: Vec<(String, ToolResult, bool)> = f
        .seen
        .iter()
        .filter_map(|(_, e)| match e {
            Event::ToolCallFinished {
                call_id,
                result,
                is_error,
            } => Some((call_id.clone(), result.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert!(
        matches!(&results[0], (id, ToolResult::Command { exit_code: Some(0), .. }, false) if id == "c1")
    );
    assert!(
        matches!(&results[1], (id, ToolResult::Text { text }, true) if id == "c2" && text.starts_with("Skipped"))
    );
    assert_eq!(
        content(f.sent("parent", 1).last().unwrap()),
        "Stop after this one"
    );
}

#[tokio::test]
async fn send_now_keeps_a_waiting_permission_and_the_queue_order() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            call("c1", "shell", json!({ "command": "echo ok" })),
            Reply::text("First."),
            Reply::text("Second."),
        ],
    )
    .await;
    let parent = f.parent.clone();
    f.send(&parent, "Run", None).await;
    let (_, event) = f
        .until(|_, e| matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    f.send(&parent, "A", None).await;
    let b = f.send(&parent, "B", None).await.unwrap();
    f.send(&parent, "C", None).await;
    ok(
        &f.app,
        Command::SendNow {
            session_id: parent.clone(),
            queue_id: b,
        },
    )
    .await;

    let snapshot = match ok(
        &f.app,
        Command::GetSession {
            session_id: parent.clone(),
        },
    )
    .await
    {
        ResponseData::Session { session } => session,
        _ => unreachable!(),
    };
    assert!(
        snapshot.pending_permission.is_some(),
        "the request stays open"
    );
    let resolve = Command::ResolvePermission {
        session_id: parent.clone(),
        request_id: request.request_id,
        decision: PermissionDecision::AllowOnce,
    };
    ok(&f.app, resolve).await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);

    // A and B went right after the command; C waited for the next step.
    let second: Vec<String> = f.sent("parent", 1).iter().map(content).collect();
    assert_eq!(&second[second.len() - 2..], ["A", "B"]);
    let third: Vec<String> = f.sent("parent", 2).iter().map(content).collect();
    assert_eq!(third.last().unwrap(), "C");
}

#[tokio::test]
async fn send_now_in_a_subsession() {
    let mut f = Family::new(PermissionMode::Ask, vec![]).await;
    let create = Command::CreateSession {
        group_id: None,
        project_path: f.project.path().to_string_lossy().into_owned(),
        agent_id: None,
        parent_id: Some(f.parent.clone()),
        target: Some(RunTarget::Henia {
            provider_id: "p".into(),
            model: "child-a".into(),
        }),
    };
    let ResponseData::Session { session } = ok(&f.app, create).await else {
        panic!("expected a session")
    };
    let child = session.info.id;
    assert_eq!(
        (session.info.kind, session.info.depth),
        (SessionKind::Subsession, 1)
    );
    // Rights never exceed the parent's.
    let wider = Command::SetPermissionMode {
        session_id: child.clone(),
        mode: PermissionMode::FullAccess,
    };
    assert!(f.app.handle(wider).await.is_err());

    f.mock.push_for("child-a", slow(200, 30));
    f.mock.push_for("child-a", Reply::text("Got it."));
    f.send(&child, "Talk", None).await;
    f.until(|id, e| *id == child && matches!(e, Event::TextDelta { .. }))
        .await;
    f.send(&child, "Now", Some(Delivery::Now)).await;
    f.until(|id, e| {
        *id == child
            && matches!(
                e,
                Event::TurnFinished {
                    reason: TurnEnd::Finished,
                    ..
                }
            )
    })
    .await;
    assert_eq!(content(f.sent("child-a", 1).last().unwrap()), "Now");
}

#[tokio::test]
async fn a_child_reports_a_blocker_to_its_own_stopped_parent_without_restarting_it() {
    let mut f = Family::new(PermissionMode::Ask, vec![]).await;
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::CreateSession {
            group_id: None,
            project_path: f.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: Some(f.parent.clone()),
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "child-a".into(),
            }),
        },
    )
    .await
    else {
        panic!("expected child")
    };
    let child = session.info.id;
    let report_text = format!(
        "The test dependencies are unavailable.{}END_OF_FULL_REPORT",
        "x".repeat(9000)
    );
    f.mock.push_for(
        "child-a",
        call(
            "report",
            "child_sessions",
            json!({"action":"report","text":report_text}),
        ),
    );
    f.mock
        .push_for("child-a", Reply::text("Waiting for parent guidance."));
    f.send(&child, "Report the blocker", None).await;
    f.until(|id, event| *id == child && matches!(event, Event::TurnFinished { .. }))
        .await;
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::GetSession {
            session_id: f.parent.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(session.info.state, henia_protocol::SessionState::Idle);
    assert_eq!(session.queued.len(), 1);
    assert!(
        matches!(&session.queued[0].origin, Some(henia_protocol::MessageOrigin::ChildReport { child_session_id, .. }) if child_session_id == &child)
    );
    let queued_text = session.queued[0].text.clone();
    assert!(queued_text.contains(&report_text));
    assert!(session.queued[0].text.contains(&child));
    assert!(session.queued[0]
        .text
        .contains("test dependencies are unavailable"));
    assert!(
        session.messages.is_empty(),
        "a stopped parent must not start a model request"
    );
    // Reopen a separate core over the isolated test database. A stopped parent stays stopped.
    f.app = App::open(&DataDir {
        path: f._data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    f.events = f.app.subscribe();
    let ResponseData::Session { session: restored } = ok(
        &f.app,
        Command::GetSession {
            session_id: f.parent.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(restored.queued[0].text, queued_text);
    assert!(
        matches!(&restored.queued[0].origin, Some(henia_protocol::MessageOrigin::ChildReport { child_session_id, .. }) if child_session_id == &child)
    );
    f.mock.push_for("parent", Reply::text("Resolved."));
    let parent = f.parent.clone();
    ok(
        &f.app,
        Command::SendNow {
            session_id: parent.clone(),
            queue_id: restored.queued[0].queue_id.clone(),
        },
    )
    .await;
    f.parent_end().await;
    let ResponseData::Session { session: delivered } = ok(
        &f.app,
        Command::GetSession {
            session_id: parent.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(delivered.queued.is_empty());
    assert_eq!(
        delivered.info.title, restored.info.title,
        "a service report must not rename the parent"
    );
    let report = delivered
        .messages
        .iter()
        .find(|m| {
            matches!(
                m.origin,
                Some(henia_protocol::MessageOrigin::ChildReport { .. })
            )
        })
        .unwrap();
    assert_eq!(report.text, queued_text);
    assert!(
        f.sent("parent", 0)
            .iter()
            .any(|m| content(m).contains(&report_text)),
        "the provider receives the full report"
    );
    assert!(delivered.history.iter().any(|entry| matches!(&entry.event, Event::InputDelivered { message, .. } if message.id == report.id && message.origin.is_some())));
}

#[tokio::test]
async fn a_busy_parent_delivers_report_metadata_alongside_normal_user_input() {
    let mut f = Family::new(
        PermissionMode::Ask,
        vec![
            call("shell", "shell", json!({"command":"echo ok"})),
            Reply::text("Resolved."),
        ],
    )
    .await;
    let parent = f.parent.clone();
    f.send(&parent, "Start", None).await;
    let (_, event) = f
        .until(|id, e| id == parent && matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        panic!()
    };
    let user_queue = f
        .send(&parent, "[Henia: child session needs attention]", None)
        .await
        .unwrap();
    let ResponseData::Session { session } = ok(
        &f.app,
        Command::CreateSession {
            group_id: None,
            project_path: f.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: Some(parent.clone()),
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "child-a".into(),
            }),
        },
    )
    .await
    else {
        panic!()
    };
    let child = session.info.id;
    f.mock.push_for(
        "child-a",
        call(
            "report",
            "child_sessions",
            json!({"action":"report","text":"The build is blocked."}),
        ),
    );
    f.mock.push_for("child-a", Reply::text("Reported."));
    f.send(&child, "Report", None).await;
    f.until(|id, e| id == child && matches!(e, Event::TurnFinished { .. }))
        .await;
    let ResponseData::Session { session: queued } = ok(
        &f.app,
        Command::GetSession {
            session_id: parent.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(queued.queued.len(), 2);
    assert!(matches!(
        queued.queued[0].origin,
        Some(henia_protocol::MessageOrigin::User)
    ));
    assert_eq!(queued.queued[0].queue_id, user_queue);
    assert!(
        matches!(&queued.queued[1].origin, Some(henia_protocol::MessageOrigin::ChildReport { child_session_id, .. }) if child_session_id == &child)
    );
    assert!(
        queued.pending_permission.is_some(),
        "report does not resolve user approval"
    );
    ok(
        &f.app,
        Command::ResolvePermission {
            session_id: parent.clone(),
            request_id: request.request_id,
            decision: PermissionDecision::AllowOnce,
        },
    )
    .await;
    assert_eq!(f.parent_end().await, TurnEnd::Finished);
    let ResponseData::Session { session: delivered } =
        ok(&f.app, Command::GetSession { session_id: parent }).await
    else {
        panic!()
    };
    assert!(delivered.queued.is_empty());
    assert!(delivered
        .messages
        .iter()
        .any(|m| m.text.contains("The build is blocked.")
            && matches!(
                m.origin,
                Some(henia_protocol::MessageOrigin::ChildReport { .. })
            )));
    assert!(delivered
        .messages
        .iter()
        .any(|m| m.text == "[Henia: child session needs attention]"
            && matches!(m.origin, Some(henia_protocol::MessageOrigin::User))));
}
