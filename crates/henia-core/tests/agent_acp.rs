//! Sessions on an external agent, against the scripted ACP agent in `examples/mock_acp.rs`.
//! `cargo test` builds the example before running these tests.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, EngineKind, Event, PermissionDecision, PermissionKind, PermissionMode,
    PermissionRequest, PromptControl, ResponseData, Role, SessionSnapshot, SessionState,
    ToolResult, TurnEnd,
};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

fn mock_agent() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_mock_acp"))
}

struct Harness {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<Event>,
    session: String,
    project: TempDir,
    _data: TempDir,
}

async fn request(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Harness {
    async fn new(mode: PermissionMode, args: &[&str]) -> Self {
        Self::with_parent(mode, args, false).await
    }

    async fn with_parent(mode: PermissionMode, args: &[&str], child: bool) -> Self {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\nbeta\n").unwrap();
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let mut events = app.subscribe();
        let agent = CustomAgent {
            id: "mock".into(),
            name: "Mock agent".into(),
            command: mock_agent().display().to_string(),
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        request(&app, Command::SaveCustomAgent { agent }).await;
        let parent_id = if child {
            let ResponseData::Session { session } = request(
                &app,
                Command::CreateSession {
                    group_id: None,
                    parent_id: None,
                    target: None,
                    project_path: project.path().display().to_string(),
                    agent_id: None,
                },
            )
            .await
            else {
                panic!("parent session")
            };
            Some(session.info.id)
        } else {
            None
        };
        let create = Command::CreateSession {
            group_id: None,
            parent_id,
            target: None,
            project_path: project.path().to_string_lossy().into_owned(),
            agent_id: Some("mock".into()),
        };
        let ResponseData::Session { session } = request(&app, create).await else {
            panic!("expected a session")
        };
        let session = session.info.id;
        // The agent starts in the background. The first update announces the session,
        // the second carries the options the agent reported.
        let mut updates = 0;
        loop {
            let (id, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
                .await
                .expect("the agent did not start")
                .unwrap();
            if id == session && matches!(event, Event::SessionUpdated { .. }) {
                updates += 1;
                if updates == 2 {
                    break;
                }
            }
            if let Event::Error { message } = event {
                panic!("the agent failed to start: {message}");
            }
        }
        let set_mode = Command::SetPermissionMode {
            session_id: session.clone(),
            mode,
        };
        request(&app, set_mode).await;
        Self {
            app,
            events,
            seen: Vec::new(),
            session,
            project,
            _data: data,
        }
    }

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

    async fn turn_end(&mut self) -> TurnEnd {
        match self
            .until(|e| matches!(e, Event::TurnFinished { .. }))
            .await
        {
            Event::TurnFinished { reason, .. } => reason,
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
        assert!(matches!(
            request_answer(&self.app, command).await,
            ResponseData::Ok
        ));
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

    fn count(&self, wanted: impl Fn(&Event) -> bool) -> usize {
        self.seen.iter().filter(|e| wanted(e)).count()
    }

    fn results(&self) -> Vec<(ToolResult, bool)> {
        self.seen
            .iter()
            .filter_map(|e| match e {
                Event::ToolCallFinished {
                    result, is_error, ..
                } => Some((result.clone(), *is_error)),
                _ => None,
            })
            .collect()
    }

    fn notes(&self) -> String {
        fs::read_to_string(self.project.path().join("notes.txt")).unwrap()
    }
}

async fn request_answer(app: &App, command: Command) -> ResponseData {
    request(app, command).await
}

/// The same scenario with an agent of version 1 of the protocol and one of version 2.
macro_rules! both_versions {
    ($($name:ident),* $(,)?) => {
        mod version_1 {
            $(#[tokio::test]
            async fn $name() {
                super::$name("--v1").await;
            })*
        }
        mod version_2 {
            $(#[tokio::test]
            async fn $name() {
                super::$name("--v2").await;
            })*
        }
    };
}

both_versions!(
    an_immediate_single_chunk_is_delivered_before_the_turn_finishes,
    text_turn_maps_to_henia_events,
    models_and_options_can_be_switched,
    an_external_conversation_forks_once_and_imports_history_without_resending_it,
    failed_external_forks_and_loads_never_fall_back_to_empty_sessions,
    allowed_edit_goes_through_henia_once,
    denied_edit_is_reported_as_failed,
    plan_mode_rejects_without_asking,
    stop_cancels_the_agent_turn_and_the_queue,
    queued_input_becomes_the_next_prompt,
    crashed_agent_ends_the_turn_and_restarts,
    limit_retry_retains_recovery_until_the_prompt_succeeds,
    successful_native_load_does_not_replay_henia_history,
    files_an_agent_reads_or_creates_go_to_the_file_widget,
);

fn load_method(version: &str) -> &'static str {
    match version {
        "--v2" => "session/resume",
        _ => "session/load",
    }
}

async fn an_immediate_single_chunk_is_delivered_before_the_turn_finishes(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    assert_eq!(h.send("show briefing").await, None);
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let text = h
        .seen
        .iter()
        .position(|e| matches!(e, Event::TextDelta { text, .. } if text.contains("show briefing")))
        .expect("the immediate answer was lost");
    let finished = h
        .seen
        .iter()
        .position(|e| matches!(e, Event::TurnFinished { .. }))
        .unwrap();
    assert!(text < finished);
}

#[tokio::test]
async fn post_turn_text_stays_before_the_next_user_across_core_reopen() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("post-turn notice").await;
    h.turn_end().await;
    h.until(
        |e| matches!(e, Event::SessionUpdated { session } if session.state == SessionState::Done),
    )
    .await;
    fs::write(h.project.path().join("idle-notice-ready"), "ready").unwrap();
    h.until(|e| matches!(e, Event::TextDelta { text, .. } if text == "Waiting for your decision."))
        .await;
    let idle = h.snapshot().await;
    h.send("hello").await;
    h.turn_end().await;
    let finished = h.snapshot().await;
    h.app.close().await;
    let reopened = App::open(&DataDir {
        path: h._data.path().into(),
        portable: true,
    })
    .unwrap();
    let restored = request(
        &reopened,
        Command::GetSession {
            session_id: h.session.clone(),
        },
    )
    .await;
    reopened.close().await;

    let old = idle.streaming.unwrap();
    let i = finished
        .messages
        .iter()
        .position(|m| m.id == old.id)
        .unwrap();
    assert_eq!(finished.messages[i].text, "Waiting for your decision.");
    assert_eq!(finished.messages[i + 1].role, Role::User);
    assert_eq!(finished.messages[i + 1].text, "hello");
    assert_eq!(finished.messages[i + 2].text, "Hello there.");
    assert_ne!(finished.messages[i + 2].id, old.id);
    let ResponseData::Session { session: restored } = restored else {
        panic!("session")
    };
    assert_eq!(
        serde_json::to_value(&restored.messages).unwrap(),
        serde_json::to_value(&finished.messages).unwrap()
    );
    let ids = |s: &SessionSnapshot| {
        s.history
            .iter()
            .filter_map(|h| match &h.event {
                Event::MessageStarted { message_id } => Some(message_id.clone()),
                Event::InputDelivered { message, .. } => Some(message.id.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&restored), ids(&finished));
}

async fn text_turn_maps_to_henia_events(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    let info = h.snapshot().await.info;
    assert_eq!(info.engine.kind, EngineKind::Agent);
    assert_eq!(info.engine.prompt, PromptControl::ManagedByAgent);
    assert_eq!(info.engine.agent_name.as_deref(), Some("Mock agent"));
    assert!(!info.engine.agent_picks_model);
    assert_eq!(info.model.as_deref(), Some("fast"));
    assert_eq!(info.provider_id, None, "an agent session needs no provider");

    assert_eq!(h.send("hello").await, None);
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let texts: Vec<&str> = h
        .seen
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, ["Hello ", "there."]);
    assert_eq!(
        h.count(|e| matches!(e, Event::ReasoningDelta { text, .. } if text == "thinking")),
        1
    );
    assert_eq!(
        h.count(|e| matches!(e, Event::PlanUpdated { plan } if plan.len() == 1)),
        1
    );

    let snapshot = h.snapshot().await;
    let roles: Vec<Role> = snapshot.messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, [Role::User, Role::Assistant]);
    assert_eq!(snapshot.messages[1].text, "Hello there.");
    assert_eq!(snapshot.messages[1].reasoning, "thinking");
    assert_eq!(snapshot.info.context_tokens, 1234);
    assert_eq!(snapshot.info.state, SessionState::Done);

    let prompt = h
        .app
        .handle(Command::GetSystemPrompt {
            session_id: h.session.clone(),
        })
        .await;
    assert!(prompt.unwrap_err().contains("Henia does not see it"));
}

async fn models_and_options_can_be_switched(version: &str) {
    let h = Harness::new(PermissionMode::Ask, &[version]).await;
    let list = Command::ListSessionModels {
        session_id: h.session.clone(),
    };
    let ResponseData::Models { models } = request(&h.app, list).await else {
        panic!("expected models")
    };
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["fast", "smart"]);
    assert_eq!(models[1].name.as_deref(), Some("Smart"));

    let set_model = Command::SetModel {
        session_id: h.session.clone(),
        provider_id: String::new(),
        model: "smart".into(),
    };
    request(&h.app, set_model).await;
    let set_mode = Command::SetAgentOption {
        session_id: h.session.clone(),
        option_id: "mode".into(),
        value: "code".into(),
    };
    request(&h.app, set_mode).await;
    let info = h.snapshot().await.info;
    assert_eq!(info.model.as_deref(), Some("smart"));
    let mode = info.engine.options.iter().find(|o| o.id == "mode").unwrap();
    assert_eq!(mode.current, "code");

    let wrong = Command::SetAgentOption {
        session_id: h.session.clone(),
        option_id: "mode".into(),
        value: "yolo".into(),
    };
    assert!(h
        .app
        .handle(wrong)
        .await
        .unwrap_err()
        .contains("not one of the values"));
}

fn external(h: &Harness) -> Command {
    Command::OpenExternalSession {
        project_path: h.project.path().display().to_string(),
        agent_id: "mock".into(),
        external_id: "11111111-1111-4111-8111-111111111111".into(),
        title: "Earlier CLI conversation".into(),
    }
}

fn rpc_log(path: &std::path::Path) -> Vec<serde_json::Value> {
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

async fn an_external_conversation_forks_once_and_imports_history_without_resending_it(
    version: &str,
) {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(
        PermissionMode::Ask,
        &[version, "--external-history", "--record-rpc", &path],
    )
    .await;
    fs::write(record.path(), "").unwrap();
    let (first, second) = tokio::join!(h.app.handle(external(&h)), h.app.handle(external(&h)));
    let ResponseData::Session { session } = first.unwrap() else {
        panic!()
    };
    let ResponseData::Session { session: again } = second.unwrap() else {
        panic!()
    };
    assert_eq!(
        session.info.id, again.info.id,
        "one managed continuation per source"
    );
    assert_eq!(session.info.engine.kind, EngineKind::Agent);
    assert_eq!(
        session
            .messages
            .iter()
            .map(|m| (m.role, m.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (Role::User, "Original question"),
            (Role::Assistant, "Original answer.")
        ]
    );
    assert!(session.streaming.is_none());
    while let Ok((id, event)) = h.events.try_recv() {
        assert!(
            !(id == session.info.id && matches!(event, Event::TextDelta { .. })),
            "imported text is not streamed again after its snapshot"
        );
    }
    assert!(session
        .history
        .iter()
        .any(|e| matches!(e.event, Event::InputDelivered { .. })));
    let calls = rpc_log(record.path());
    let forks: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/fork")
        .collect();
    assert_eq!(forks.len(), 1);
    assert_eq!(
        forks[0]["params"]["sessionId"],
        "11111111-1111-4111-8111-111111111111"
    );
    let loaded = calls
        .iter()
        .find(|c| c["method"] == load_method(version))
        .unwrap();
    assert_ne!(
        loaded["params"]["sessionId"],
        forks[0]["params"]["sessionId"]
    );
    assert!(!calls
        .iter()
        .any(|c| c["method"] == "session/new" || c["method"] == "session/prompt"));
    h.session = session.info.id.clone();
    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "Hello there."
    );
    let calls = rpc_log(record.path());
    let prompt = calls
        .iter()
        .find(|c| c["method"] == "session/prompt")
        .unwrap()["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("hello"));
    assert!(
        !prompt.contains("Original question"),
        "the original context stays inside the CLI fork"
    );
    request(
        &h.app,
        Command::ArchiveSession {
            session_id: h.session.clone(),
        },
    )
    .await;
    let ResponseData::Session { session: restored } = request(&h.app, external(&h)).await else {
        panic!()
    };
    assert_eq!(restored.info.id, h.session);
    assert!(restored.info.archived_at.is_none());
    assert_eq!(
        restored.messages.len(),
        4,
        "reconnecting does not import the old replay twice"
    );
}

async fn failed_external_forks_and_loads_never_fall_back_to_empty_sessions(version: &str) {
    for failure in ["--fork-error", "--external-load-error"] {
        let record = tempfile::NamedTempFile::new().unwrap();
        let path = record.path().display().to_string();
        let h = Harness::new(
            PermissionMode::Ask,
            &[
                version,
                "--external-history",
                failure,
                "--record-rpc",
                &path,
            ],
        )
        .await;
        fs::write(record.path(), "").unwrap();
        assert!(h.app.handle(external(&h)).await.is_err());
        let calls = rpc_log(record.path());
        assert!(!calls
            .iter()
            .any(|c| c["method"] == "session/new" || c["method"] == "session/prompt"));
        let ResponseData::Sessions { sessions } = request(&h.app, Command::ListSessions).await
        else {
            panic!()
        };
        let imported = sessions.iter().find(|s| s.id != h.session).unwrap();
        let ResponseData::Session { session } = request(
            &h.app,
            Command::GetSession {
                session_id: imported.id.clone(),
            },
        )
        .await
        else {
            panic!()
        };
        assert!(session.messages.is_empty(), "failed replay is discarded");
    }
}

#[tokio::test]
async fn lifecycle_wait_stays_running_in_live_metadata_and_snapshots_until_the_tool_finishes() {
    let mut h = Harness::new(
        PermissionMode::FullAccess,
        &["--mcp-http", "--early-prompt-response"],
    )
    .await;
    h.send(r#"bridge henia_wait_for {"conditions":[{"kind":"file","path":"ready.txt","change":"appears"}],"timeout_seconds":10}"#).await;
    h.until(|e| matches!(e, Event::WaitUpdated { wait } if wait.state == henia_protocol::WaitState::Waiting)).await;
    request(
        &h.app,
        Command::RenameSession {
            session_id: h.session.clone(),
            title: "Testing while waiting".into(),
        },
    )
    .await;
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Running);
    assert!(!snapshot
        .history
        .iter()
        .any(|e| matches!(e.event, Event::TurnFinished { .. })));
    fs::write(
        h.project.path().join("respond.txt"),
        "respond before the tool",
    )
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while !h.project.path().join("responded.txt").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_millis(150),
            h.until(|e| matches!(e, Event::TurnFinished { .. }))
        )
        .await
        .is_err(),
        "the prompt response must not finish an active foreground tool"
    );
    assert_eq!(h.snapshot().await.info.state, SessionState::Running);
    fs::write(h.project.path().join("ready.txt"), "ready").unwrap();
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let tool = h
        .seen
        .iter()
        .position(|e| matches!(e, Event::ToolCallFinished { .. }))
        .unwrap();
    let finish = h
        .seen
        .iter()
        .position(|e| matches!(e, Event::TurnFinished { .. }))
        .unwrap();
    let start = h
        .seen
        .iter()
        .position(|e| {
            matches!(e,
                Event::SessionUpdated { session } if session.state == SessionState::Running
            )
        })
        .unwrap();
    assert!(tool < finish);
    assert!(h.seen[start..finish]
        .iter()
        .filter_map(|e| match e {
            Event::SessionUpdated { session } => Some(session.state),
            _ => None,
        })
        .all(|s| s == SessionState::Running));
    h.until(
        |e| matches!(e, Event::SessionUpdated { session } if session.state == SessionState::Done),
    )
    .await;
    assert_eq!(h.snapshot().await.info.state, SessionState::Done);
    request(
        &h.app,
        Command::SetModel {
            session_id: h.session.clone(),
            provider_id: String::new(),
            model: "smart".into(),
        },
    )
    .await;
    assert_eq!(h.snapshot().await.info.state, SessionState::Done);
    h.app.close().await;
}

#[tokio::test]
async fn idle_configuration_notices_finish_before_the_next_prompt() {
    let mut h = Harness::new(PermissionMode::Ask, &["--config-notice"]).await;
    request(
        &h.app,
        Command::SetModel {
            session_id: h.session.clone(),
            provider_id: String::new(),
            model: "smart".into(),
        },
    )
    .await;
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Idle);
    assert!(
        snapshot.streaming.is_none(),
        "a configuration notice is not an active turn"
    );
    assert!(snapshot
        .messages
        .iter()
        .any(|m| m.text == "Configuration changed."));
    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.messages.last().unwrap().text, "Hello there.");
}

#[tokio::test]
async fn models_requested_immediately_after_creation_wait_for_agent_options() {
    let h = Harness::new(PermissionMode::Ask, &[]).await;
    let ResponseData::Session { session } = request(
        &h.app,
        Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: h.project.path().display().to_string(),
            agent_id: Some("mock".into()),
        },
    )
    .await
    else {
        panic!("expected a session")
    };
    let ResponseData::Models { models } = request(
        &h.app,
        Command::ListSessionModels {
            session_id: session.info.id,
        },
    )
    .await
    else {
        panic!("expected models")
    };
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["fast", "smart"]
    );
}

#[tokio::test]
async fn new_models_of_an_updated_agent_reach_the_older_sessions() {
    let h = Harness::new(PermissionMode::Ask, &[]).await;
    let create = || Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: None,
        project_path: h.project.path().display().to_string(),
        agent_id: Some("mock".into()),
    };
    async fn created(app: &App, command: Command) -> String {
        let ResponseData::Session { session } = request(app, command).await else {
            panic!("expected a session")
        };
        let session_id = session.info.id;
        let list = Command::ListSessionModels {
            session_id: session_id.clone(),
        };
        request(app, list).await;
        session_id
    }
    async fn models(app: &App, session_id: &str) -> (Vec<String>, Option<String>, u64) {
        let ResponseData::Session { session } = request(
            app,
            Command::GetSession {
                session_id: session_id.into(),
            },
        )
        .await
        else {
            panic!("expected a session")
        };
        let info = session.info;
        let option = info.engine.options.iter().find(|o| o.id == "model");
        let values = option.unwrap().values.iter().map(|v| v.value.clone());
        (values.collect(), info.model, info.updated_at)
    }
    let closed = created(&h.app, create()).await;
    let open = created(&h.app, create()).await;
    let before = models(&h.app, &closed).await;
    assert_eq!(before.0, ["fast", "smart"]);
    h.app.close().await;

    let app = App::open(&DataDir {
        path: h._data.path().into(),
        portable: true,
    })
    .unwrap();
    let agent = CustomAgent {
        id: "mock".into(),
        name: "Mock agent".into(),
        command: mock_agent().display().to_string(),
        args: vec!["--newer-models".into()],
    };
    request(&app, Command::SaveCustomAgent { agent }).await;
    // One older session is loaded, the other only lies in the store.
    assert_eq!(models(&app, &open).await.0, ["fast", "smart"]);
    created(&app, create()).await;
    let after = models(&app, &closed).await;
    let opened = models(&app, &open).await;
    app.close().await;
    assert_eq!(after.0, ["fast", "smart", "newest"]);
    assert_eq!(opened.0, ["fast", "smart", "newest"]);
    // Neither the chosen model nor the place in the list moves.
    assert_eq!((after.1, after.2), (before.1, before.2));
}

/// The adapter is already the newest and no session asks: the case after an update of Henia.
#[tokio::test]
async fn sessions_get_the_models_of_an_installed_agent_by_themselves() {
    std::env::set_var("HENIA_ACP_REGISTRY_URL", "http://127.0.0.1:9/");
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let install = |version: &str, args: &str| {
        let root = data.path().join("agents/fixture");
        let package = root.join("node_modules/fixture-acp");
        fs::create_dir_all(&package).unwrap();
        let manifest = format!(r#"{{"version":"{version}","bin":"cli.js"}}"#);
        fs::write(package.join("package.json"), manifest).unwrap();
        let program = serde_json::to_string(&mock_agent()).unwrap();
        let script = format!(
            "require('node:child_process').spawn({program}, {args}, {{ stdio: 'inherit' }});"
        );
        fs::write(package.join("cli.js"), script).unwrap();
        let record = r#"{"name":"Fixture","package":"fixture-acp","args":[],"env":{}}"#;
        fs::write(root.join("henia-agent.json"), record).unwrap();
    };
    let open = || {
        App::open(&DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap()
    };
    install("1.0.0", "[]");
    let app = open();
    let mut sessions = Vec::new();
    for _ in 0..2 {
        let create = Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.path().display().to_string(),
            agent_id: Some("fixture".into()),
        };
        let ResponseData::Session { session } = request(&app, create).await else {
            panic!("expected a session")
        };
        let session_id = session.info.id;
        let list = Command::ListSessionModels {
            session_id: session_id.clone(),
        };
        request(&app, list).await;
        sessions.push(session_id);
    }
    app.close().await;

    install("1.1.0", r#"["--newer-models"]"#);
    let app = open();
    let deadline = std::time::Instant::now() + Duration::from_secs(40);
    for session_id in sessions {
        loop {
            let get = Command::GetSession {
                session_id: session_id.clone(),
            };
            let ResponseData::Session { session } = request(&app, get).await else {
                panic!("expected a session")
            };
            let options = &session.info.engine.options;
            let model = options.iter().find(|o| o.id == "model").unwrap();
            if model.values.iter().any(|v| v.value == "newest") {
                break;
            }
            assert!(std::time::Instant::now() < deadline, "{:?}", model.values);
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    app.close().await;
}

#[tokio::test]
async fn agent_without_models_picks_its_own() {
    let mut h = Harness::new(PermissionMode::Ask, &["--no-models"]).await;
    let info = h.snapshot().await.info;
    assert!(info.engine.agent_picks_model);
    assert!(info.engine.options.is_empty());
    assert_eq!(info.model, None);
    let list = Command::ListSessionModels {
        session_id: h.session.clone(),
    };
    let ResponseData::Models { models } = request(&h.app, list).await else {
        panic!("expected models")
    };
    assert!(models.is_empty());
    let set_model = Command::SetModel {
        session_id: h.session.clone(),
        provider_id: String::new(),
        model: "x".into(),
    };
    assert!(h
        .app
        .handle(set_model)
        .await
        .unwrap_err()
        .contains("picks the model itself"));
    h.send("hi").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
}

async fn allowed_edit_goes_through_henia_once(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("edit notes.txt").await;
    let asked = h.permission().await;
    assert_eq!(asked.kind, PermissionKind::Edit);
    let title = if version == "--v2" {
        "May I?"
    } else {
        "Edit the notes"
    };
    assert_eq!(asked.title.as_deref(), Some(title));
    assert!(asked.can_always);
    assert!(asked.path.as_deref().unwrap().ends_with("notes.txt"));
    assert_eq!(h.snapshot().await.info.state, SessionState::WaitingForUser);
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    assert_eq!(h.notes(), "ALPHA\nBETA\n");
    // The write the user allowed through the agent is not asked about a second time.
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        1
    );
    let (result, is_error) = h.results().remove(0);
    assert!(!is_error);
    let ToolResult::Diff { path, diff } = result else {
        panic!("expected a diff")
    };
    assert_eq!(path, "notes.txt");
    assert!(diff.contains("-alpha") && diff.contains("+ALPHA"), "{diff}");
    let started = |e: &Event| matches!(e, Event::ToolCallStarted { title: Some(t), kind: Some(henia_protocol::ToolCallKind::Edit), .. } if t == "Edit the notes");
    assert_eq!(h.count(started), 1);
    let roles: Vec<Role> = h.snapshot().await.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        [Role::User, Role::Assistant, Role::Tool, Role::Assistant]
    );
}

async fn denied_edit_is_reported_as_failed(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("edit notes.txt").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(h.notes(), "alpha\nbeta\n");
    let (result, is_error) = h.results().remove(0);
    assert!(is_error);
    assert_eq!(
        result,
        ToolResult::Text {
            text: "The user rejected the edit.".into()
        }
    );
}

#[tokio::test]
async fn approval_covers_only_the_approved_file() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("sneaky notes.txt other.txt").await;
    let asked = h.permission().await;
    assert!(asked.path.as_deref().unwrap().ends_with("notes.txt"));
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    // Writing a different file is asked about on its own.
    let second = h.permission().await;
    assert_eq!(second.kind, PermissionKind::Edit);
    assert_eq!(second.tool, "fs/write_text_file");
    assert!(second.path.as_deref().unwrap().ends_with("other.txt"));
    h.resolve(&second, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(!h.project.path().join("other.txt").exists());
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "write refused"
    );
}

impl Harness {
    fn last_text(snapshot: &SessionSnapshot) -> String {
        snapshot.messages.last().unwrap().text.clone()
    }

    fn asked_count(&self) -> usize {
        self.count(|e| matches!(e, Event::PermissionRequested { .. }))
    }
}

#[tokio::test]
async fn approval_of_one_command_does_not_cover_another() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("perm A B").await;
    let asked = h.permission().await;
    assert!(asked.command.as_deref().unwrap().ends_with("--say A"));
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    // Command B was never approved: Henia asks before running it.
    let second = h.permission().await;
    assert_eq!(second.tool, "terminal/create");
    assert!(second.command.as_deref().unwrap().ends_with("--say B"));
    h.resolve(&second, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        Harness::last_text(&h.snapshot().await),
        "perm=a1 term=refused"
    );

    // The same command that was approved runs without a second question.
    h.send("perm A A").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(Harness::last_text(&h.snapshot().await), "perm=a1 term=ran");
    assert_eq!(h.asked_count(), 3);
}

#[tokio::test]
async fn unused_or_denied_approvals_do_not_last() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    // Approved but not used in this turn.
    h.send("perm A -").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    // The next turn runs the same command without asking the agent's way: Henia asks.
    h.send("perm - A").await;
    let again = h.permission().await;
    assert_eq!(again.tool, "terminal/create");
    h.resolve(&again, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    // A refusal leaves nothing behind either.
    h.send("perm A A").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::Deny).await;
    let after_deny = h.permission().await;
    assert_eq!(after_deny.tool, "terminal/create");
    h.resolve(&after_deny, PermissionDecision::Deny).await;
    let reason = h.turn_end().await;
    let errors: Vec<_> = h
        .seen
        .iter()
        .filter_map(|event| match event {
            Event::Error { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(reason, TurnEnd::Finished, "mock ACP errors: {errors:?}");
    assert_eq!(
        Harness::last_text(&h.snapshot().await),
        "perm=r1 term=refused"
    );
}

#[tokio::test]
async fn always_allow_for_an_agent_becomes_a_henia_rule() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("perm A -").await;
    let asked = h.permission().await;
    assert!(asked.can_always);
    h.resolve(&asked, PermissionDecision::AllowAlways { prefix: None })
        .await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    // Henia keeps the rule; the agent was told "this time" only.
    assert_eq!(
        Harness::last_text(&h.snapshot().await),
        "perm=a1 term=skipped"
    );

    // The rule, matched word by word, covers the plain command in a later turn.
    h.send("perm - B").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        Harness::last_text(&h.snapshot().await),
        "perm=none term=ran"
    );
    assert_eq!(h.asked_count(), 1);
}

#[tokio::test]
async fn accept_edits_approves_declared_edits_only() {
    let mut h = Harness::new(PermissionMode::AcceptEdits, &[]).await;
    h.send("edit notes.txt").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );
    assert_eq!(h.notes(), "ALPHA\nBETA\n");

    // A call of an unknown kind is asked about even though it names a file in the project.
    h.send("mystery").await;
    let asked = h.permission().await;
    h.resolve(&asked, PermissionDecision::Deny).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "answer \"r1\""
    );
}

async fn plan_mode_rejects_without_asking(version: &str) {
    let mut h = Harness::new(PermissionMode::Plan, &[version]).await;
    h.send("edit notes.txt").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );
    assert_eq!(h.notes(), "alpha\nbeta\n");
}

#[tokio::test]
async fn attachment_path_containing_run_does_not_request_a_terminal() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let text = "Remember coffee, attachment: H:/fixtures/.test-runtime/brief.txt";
    let mut child = tokio::process::Command::new(mock_agent())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    let prompt = serde_json::json!({"jsonrpc":"2.0", "id":"fixture", "method":"session/prompt",
        "params":{"sessionId":"s1", "prompt":[{"type":"text", "text":text}]}});
    input
        .write_all(format!("{prompt}\n").as_bytes())
        .await
        .unwrap();
    let trace = tokio::time::timeout(Duration::from_secs(5), async {
        let mut trace = Vec::new();
        while let Some(line) = output.next_line().await.unwrap() {
            let message: serde_json::Value = serde_json::from_str(&line).unwrap();
            let done = message["id"] == "fixture";
            trace.push(message);
            if done {
                return trace;
            }
        }
        panic!("mock closed before prompt response");
    })
    .await;
    child.kill().await.unwrap();
    child.wait().await.unwrap();
    let trace = trace.expect("ordinary attachment prompt did not finish");
    assert_eq!(trace.last().unwrap()["result"]["stopReason"], "end_turn");
    assert!(!trace.iter().any(|message| {
        message["method"].as_str().is_some_and(|method| {
            method.starts_with("terminal/") || method == "session/request_permission"
        })
    }));

    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send(text).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );
    assert_eq!(h.count(|e| matches!(e, Event::ToolCallStarted { .. })), 0);
    h.app.close().await;
}

#[tokio::test]
async fn exact_and_prefixed_run_commands_still_require_terminal_approval() {
    for text in ["run", "run it", "  run  ", " run video "] {
        let mut h = Harness::new(PermissionMode::Ask, &[]).await;
        h.send(text).await;
        let asked = h.permission().await;
        assert_eq!(asked.kind, PermissionKind::Command);
        assert_eq!(asked.tool, "terminal/create");
        h.resolve(&asked, PermissionDecision::AllowOnce).await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        h.app.close().await;
    }
}

#[tokio::test]
async fn terminal_runs_after_permission() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("run it").await;
    // The agent asked for no permission itself, so Henia asks before running the command.
    let asked = h.permission().await;
    assert_eq!(asked.kind, PermissionKind::Command);
    assert!(asked
        .command
        .as_deref()
        .unwrap()
        .ends_with("--say hi from terminal"));
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    let (result, is_error) = h.results().remove(0);
    assert!(!is_error);
    let ToolResult::Command {
        output, exit_code, ..
    } = result
    else {
        panic!("expected command output")
    };
    assert_eq!((output.trim(), exit_code), ("hi from terminal", Some(0)));
    let snapshot = h.snapshot().await;
    assert!(snapshot
        .messages
        .last()
        .unwrap()
        .text
        .contains("exit 0 output hi from terminal"));
}

async fn stop_cancels_the_agent_turn_and_the_queue(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("slow").await;
    h.until(|e| matches!(e, Event::TextDelta { .. })).await;
    let queued = h
        .send("never mind")
        .await
        .expect("queued while the agent works");
    request(
        &h.app,
        Command::Stop {
            session_id: h.session.clone(),
        },
    )
    .await;
    assert_eq!(h.turn_end().await, TurnEnd::Stopped);
    h.until(|e| matches!(e, Event::InputCancelled { queue_id } if *queue_id == queued))
        .await;

    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Idle);
    let partial = snapshot.messages.last().unwrap();
    assert!(partial.text.starts_with("word0 ") && !partial.text.contains("word199"));
    // The agent is still usable.
    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
}

async fn queued_input_becomes_the_next_prompt(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("edit notes.txt").await;
    let asked = h.permission().await;
    let queued = h.send("hello").await.expect("queued");
    h.resolve(&asked, PermissionDecision::AllowOnce).await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);

    assert_eq!(
        h.count(|e| matches!(e, Event::TurnFinished { .. })),
        1,
        "one turn covers both"
    );
    let delivered =
        |e: &Event| matches!(e, Event::InputDelivered { queue_id: Some(id), .. } if *id == queued);
    assert_eq!(h.count(delivered), 1);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.messages.last().unwrap().text, "Hello there.");
}

async fn crashed_agent_ends_the_turn_and_restarts(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    let crashed =
        |e: &Event| matches!(e, Event::Error { message } if message.contains("simulated crash"));
    assert_eq!(h.count(crashed), 1);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Error);
    assert_eq!(snapshot.messages.last().unwrap().text, "About to fail");

    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "Hello there."
    );
}

#[tokio::test]
async fn conversation_reset_warns_and_continues_with_persisted_history() {
    for args in [vec![], vec!["--external-history", "--external-load-error"]] {
        assert_conversation_reset(&args).await;
    }
}

/// The agent does not keep a conversation it never got a message in: losing it is no news,
/// and the first message still brings the history.
#[tokio::test]
async fn an_unused_conversation_that_is_gone_is_not_reported_as_lost() {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("the goal of this session").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let agent = CustomAgent {
        id: "mock-2".into(),
        name: "Second mock".into(),
        command: mock_agent().display().to_string(),
        args: vec![
            "--external-history".into(),
            "--external-load-error".into(),
            "--record-rpc".into(),
            path,
        ],
    };
    request(&h.app, Command::SaveCustomAgent { agent }).await;
    let switch = Command::ContinueOn {
        session_id: h.session.clone(),
        target: henia_protocol::RunTarget::Agent {
            agent_id: "mock-2".into(),
            model: None,
        },
    };
    request(&h.app, switch).await;
    for _ in 0..2 {
        h.app.close().await;
        h.app = App::open(&DataDir {
            path: h._data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        h.events = h.app.subscribe();
        let list = Command::ListSessionModels {
            session_id: h.session.clone(),
        };
        request(&h.app, list).await;
    }
    h.send("go on").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let history = h.snapshot().await.history;
    assert!(!history
        .iter()
        .any(|e| matches!(e.event, Event::ConversationReset { .. })));
    let calls = rpc_log(record.path());
    let last = calls.iter().rfind(|c| c["method"] == "session/prompt");
    let text = last.unwrap()["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.contains("the goal of this session"), "{text}");
}

async fn assert_conversation_reset(args: &[&str]) {
    let mut h = Harness::new(PermissionMode::Ask, args).await;
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    h.seen.clear();
    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(h.count(|e| matches!(e, Event::Error { .. })), 0);
    assert_eq!(h.count(|e| matches!(e, Event::ConversationReset { .. })), 1);
    let snapshot = h.snapshot().await;
    assert_eq!(snapshot.info.state, SessionState::Done);
    assert_eq!(snapshot.messages.last().unwrap().text, "Hello there.");
    assert!(snapshot.history.iter().any(|entry| matches!(
        &entry.event,
        Event::ConversationReset { id, agent_name } if !id.is_empty() && agent_name == "Mock agent"
    )));
    let store = henia_core::store::Store::open(&h._data.path().join("henia.db")).unwrap();
    assert!(store
        .load_events(&h.session)
        .unwrap()
        .iter()
        .any(|entry| matches!(entry.event, Event::ConversationReset { .. })));
}

#[tokio::test]
async fn fresh_native_sessions_receive_saved_henia_context_once_after_restart() {
    for load_flags in [vec![], vec!["--external-history", "--external-load-error"]] {
        let record = tempfile::NamedTempFile::new().unwrap();
        let path = record.path().display().to_string();
        let mut flags = load_flags;
        flags.extend(["--record-rpc", &path, "--read-recovery"]);
        let mut h = Harness::new(PermissionMode::Ask, &flags).await;
        fs::write(
            h.project.path().join("AGENTS.md"),
            "Project rule: keep the coffee requirement.",
        )
        .unwrap();
        let attachment =
            henia_core::attachments::folder(h._data.path(), &h.session).join("brief.txt");
        fs::create_dir_all(attachment.parent().unwrap()).unwrap();
        fs::write(&attachment, "Keep the coffee requirement").unwrap();
        h.send(&format!(
            "Remember coffee, attachment: {}",
            attachment.display()
        ))
        .await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        h.send("edit notes.txt").await;
        let permission = h.permission().await;
        h.resolve(&permission, PermissionDecision::AllowOnce).await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        h.send("crash").await;
        assert_eq!(h.turn_end().await, TurnEnd::Error);
        let before = h.snapshot().await;
        let store = henia_core::store::Store::open(&h._data.path().join("henia.db")).unwrap();
        store
            .set_json_setting(
                &format!("compaction:{}", h.session),
                &henia_protocol::Compaction {
                    id: "summary-1".into(),
                    summary: "Decision: keep coffee and review notes.".into(),
                    upto_message_id: before.messages[1].id.clone(),
                    compacted_messages: 2,
                    auto: false,
                    model: None,
                    tokens_before: 100,
                    tokens_after: 20,
                },
            )
            .unwrap();
        drop(store);
        h.app = App::open(&DataDir {
            path: h._data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        h.events = h.app.subscribe();
        h.send("current unique hello request").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        let calls = rpc_log(record.path());
        let prompt = calls
            .iter()
            .rev()
            .find(|c| c["method"] == "session/prompt")
            .unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(prompt.contains("<recovered Henia context>"));
        assert!(prompt.contains("Decision: keep coffee"));
        assert!(prompt.contains("Project rule: keep the coffee requirement."));
        assert!(prompt.contains("brief.txt"));
        assert!(prompt.contains("\"role\":\"tool\""));
        assert!(prompt.contains("tool_calls"));
        assert!(prompt.contains("+ALPHA"));
        assert!(!prompt.contains("\"reasoning\""));
        assert_eq!(prompt.matches("current unique hello request").count(), 1);
        let archive = prompt
            .lines()
            .find_map(|line| {
                line.strip_prefix("Complete saved context (JSONL, use your file reader or ACP fs/read_text_file): ")
            })
            .unwrap();
        let saved = fs::read_to_string(archive).unwrap();
        assert!(!saved.contains("Keep the coffee")); // The attachment stays a reference.
        assert!(saved.contains("brief.txt"));
        assert!(!saved.contains("current unique hello request"));
        assert!(h
            .snapshot()
            .await
            .messages
            .last()
            .unwrap()
            .text
            .contains("Recovery archive read through core."));
        h.send("next unique hello request").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        let calls = rpc_log(record.path());
        let next = calls
            .iter()
            .rev()
            .find(|c| c["method"] == "session/prompt")
            .unwrap()["params"]["prompt"][0]["text"]
            .as_str()
            .unwrap();
        assert!(!next.contains("<recovered Henia context>"));
        assert!(!next.contains("Decision: keep coffee"));
        assert!(h.snapshot().await.messages.len() > before.messages.len());
    }
}

async fn successful_native_load_does_not_replay_henia_history(version: &str) {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(
        PermissionMode::Ask,
        &[version, "--external-history", "--record-rpc", &path],
    )
    .await;
    h.send("old unique hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    h.app = App::open(&DataDir {
        path: h._data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    h.events = h.app.subscribe();
    h.send("new unique hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let calls = rpc_log(record.path());
    assert!(calls.iter().any(|c| c["method"] == load_method(version)));
    let prompt = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap()["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap();
    assert!(!prompt.contains("<recovered Henia context>"));
    assert!(!prompt.contains("old unique hello request"));
    assert_eq!(prompt.matches("new unique hello request").count(), 1);
}

#[tokio::test]
async fn recovery_pending_before_first_prompt_survives_restart_and_native_load() {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(
        PermissionMode::Ask,
        &["--external-history", "--record-rpc", &path],
    )
    .await;
    h.send("saved unique hello goal").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    // Persisted state of a fresh native conversation that has not received its first prompt.
    let store = henia_core::store::Store::open(&h._data.path().join("henia.db")).unwrap();
    let native = store
        .setting(&format!("acp_session:{}", h.session))
        .unwrap()
        .unwrap();
    store
        .set_setting(
            &format!("acp_recovery_pending:{}", h.session),
            Some(&native),
        )
        .unwrap();
    drop(store);
    h.app = App::open(&DataDir {
        path: h._data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    h.events = h.app.subscribe();
    h.send("resume unique hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    h.send("following unique hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let calls = rpc_log(record.path());
    let prompts: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["params"]["prompt"][0]["text"].as_str().unwrap())
        .collect();
    assert!(prompts[prompts.len() - 2].contains("<recovered Henia context>"));
    assert!(!prompts[prompts.len() - 1].contains("<recovered Henia context>"));
}

async fn limit_retry_retains_recovery_until_the_prompt_succeeds(version: &str) {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(PermissionMode::Ask, &[version, "--record-rpc", &path]).await;
    h.send("prior unique hello goal").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    h.send("limit unique hello request").await;
    h.until(|e| matches!(e, Event::TurnPaused { .. })).await;
    request(
        &h.app,
        Command::ContinueNow {
            session_id: h.session.clone(),
        },
    )
    .await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let calls = rpc_log(record.path());
    let prompts: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["params"]["prompt"][0]["text"].as_str().unwrap())
        .collect();
    let initial = prompts[prompts.len() - 2];
    let retry = prompts[prompts.len() - 1];
    assert!(initial.contains("<recovered Henia context>"));
    assert!(retry.contains("<recovered Henia context>"));
    assert!(retry.contains("prior unique hello goal"));
    assert!(retry.ends_with("limit unique hello request"));
    assert_eq!(retry.matches("limit unique hello request").count(), 1);
    h.send("after retry unique hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let calls = rpc_log(record.path());
    let last = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap();
    let text = last["params"]["prompt"][0]["text"].as_str().unwrap();
    assert!(text.ends_with("after retry unique hello"));
    assert_eq!(text.matches("after retry unique hello").count(), 1);
    assert!(text.contains("stop and reap temporary test processes"));
    assert!(!text.contains("<recovered Henia context>"));
    assert!(!text.contains("prior unique hello goal"));
}

#[tokio::test]
async fn engine_switch_to_a_fresh_native_session_receives_saved_context() {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(PermissionMode::Ask, &["--record-rpc", &path]).await;
    h.send("previous unique hello goal").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    request(
        &h.app,
        Command::SaveCustomAgent {
            agent: CustomAgent {
                id: "mock-2".into(),
                name: "Second mock".into(),
                command: mock_agent().display().to_string(),
                args: vec!["--record-rpc".into(), path],
            },
        },
    )
    .await;
    request(
        &h.app,
        Command::ContinueOn {
            session_id: h.session.clone(),
            target: henia_protocol::RunTarget::Agent {
                agent_id: "mock-2".into(),
                model: None,
            },
        },
    )
    .await;
    h.send("switch unique hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let calls = rpc_log(record.path());
    let prompt = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap()["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("<recovered Henia context>"));
    assert!(prompt.contains("previous unique hello goal"));
    assert_eq!(prompt.matches("switch unique hello request").count(), 1);
}

#[tokio::test]
async fn resource_policy_root_idle_releases_budget_and_reconnects_with_saved_goal() {
    let tree_file = tempfile::NamedTempFile::new().unwrap();
    let log_file = tempfile::NamedTempFile::new().unwrap();
    let path = tree_file.path().display().to_string();
    let log = log_file.path().display().to_string();
    let mut h = Harness::new(
        PermissionMode::Ask,
        &["--idle-tree", &path, "--record-rpc", &log],
    )
    .await;
    let owned = idle_tree(tree_file.path()).await;
    h.send("resource policy saved hello goal").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let ResponseData::Processes {
        processes,
        system_load,
    } = request(&h.app, Command::ListProcesses).await
    else {
        panic!("processes")
    };
    assert!(processes.iter().any(|p| p.pid == owned[0]));
    assert!(system_load.unwrap().reserved_memory_bytes > 0);
    tokio::time::sleep(Duration::from_millis(50)).await;
    h.app.clock().advance(Duration::from_secs(301));
    wait_idle_tree_gone(&owned).await;
    let ResponseData::Processes {
        processes,
        system_load,
    } = request(&h.app, Command::ListProcesses).await
    else {
        panic!("processes")
    };
    assert!(!processes.iter().any(|p| p.pid == owned[0]));
    assert_eq!(system_load.unwrap().reserved_memory_bytes, 0);
    h.send("resource policy reconnect hello request").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "Hello there."
    );
    let calls = rpc_log(log_file.path());
    let prompt = calls
        .iter()
        .rev()
        .find(|c| c["method"] == "session/prompt")
        .unwrap()["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("<recovered Henia context>"));
    assert!(prompt.contains("resource policy saved hello goal"));
    assert_eq!(
        prompt
            .matches("resource policy reconnect hello request")
            .count(),
        1
    );
    let next = idle_tree(tree_file.path()).await;
    request(
        &h.app,
        Command::DeleteSession {
            session_id: h.session.clone(),
            force: true,
        },
    )
    .await;
    wait_idle_tree_gone(&next).await;
    let ResponseData::Processes { system_load, .. } = request(&h.app, Command::ListProcesses).await
    else {
        panic!("processes")
    };
    assert_eq!(system_load.unwrap().reserved_memory_bytes, 0);
}

#[tokio::test]
async fn idle_shutdown_is_idempotent_and_releases_pending_requests_and_stdio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("tree.json");
    let (conn, mut incoming) = henia_core::acp::Connection::spawn(
        &henia_core::agents::Launch {
            name: "idle-shutdown-test".into(),
            program: mock_agent(),
            args: vec!["--idle-tree".into(), path.display().to_string()],
            env: vec![],
        },
        dir.path(),
        henia_protocol::ProcessKind::Agent,
    )
    .unwrap();
    let pids = idle_tree(&path).await;
    let pending = tokio::spawn({
        let conn = conn.clone();
        async move { conn.request("never_answered", serde_json::json!({})).await }
    });
    tokio::task::yield_now().await;
    tokio::join!(conn.shutdown(), conn.shutdown());
    wait_idle_tree_gone(&pids).await;
    assert!(pending.await.unwrap().is_err());
    assert!(
        tokio::time::timeout(Duration::from_secs(1), incoming.recv())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn idle_crashed_agent_also_releases_its_mcp_descendants() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let path = file.path().display().to_string();
    let mut h = Harness::with_parent(PermissionMode::Ask, &["--idle-tree", &path], true).await;
    let pids = idle_tree(file.path()).await;
    h.send("crash").await;
    assert_eq!(h.turn_end().await, TurnEnd::Error);
    wait_idle_tree_gone(&pids).await;
}

#[tokio::test]
async fn idle_finished_children_release_the_whole_tree_and_reconnect_with_history() {
    for load in [false, true] {
        let tree_file = tempfile::NamedTempFile::new().unwrap();
        let log_file = tempfile::NamedTempFile::new().unwrap();
        let path = tree_file.path().display().to_string();
        let log = log_file.path().display().to_string();
        let mut args = vec!["--idle-tree", &path, "--record-rpc", &log];
        if load {
            args.push("--external-history");
        }
        let mut h = Harness::with_parent(PermissionMode::Ask, &args, true).await;
        let pids = idle_tree(tree_file.path()).await;
        h.send("remember idle recovery hello").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.app.clock().advance(Duration::from_secs(61));
        wait_idle_tree_gone(&pids).await;
        h.send("new hello after idle cleanup").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        let calls = rpc_log(log_file.path());
        let last = calls
            .iter()
            .rev()
            .find(|c| c["method"] == "session/prompt")
            .unwrap();
        let prompt = last["params"]["prompt"][0]["text"].as_str().unwrap();
        assert_eq!(prompt.contains("<recovered Henia context>"), !load);
        assert!(prompt.contains("stop and reap temporary test processes"));
        if load {
            assert!(calls.iter().any(|c| c["method"] == "session/load"));
        } else {
            assert!(prompt.contains("remember idle recovery hello"));
        }
        assert_eq!(prompt.matches("new hello after idle cleanup").count(), 1);
        let next = idle_tree(tree_file.path()).await;
        request(
            &h.app,
            Command::DeleteSession {
                session_id: h.session.clone(),
                force: true,
            },
        )
        .await;
        wait_idle_tree_gone(&next).await;
    }
}

#[tokio::test]
async fn idle_cleanup_preserves_active_turns_permissions_and_limits_then_cleans_cancelled_children()
{
    for task in ["slow", "edit notes.txt", "limit hello"] {
        let tree_file = tempfile::NamedTempFile::new().unwrap();
        let path = tree_file.path().display().to_string();
        let mut h = Harness::with_parent(PermissionMode::Ask, &["--idle-tree", &path], true).await;
        let pids = idle_tree(tree_file.path()).await;
        request(
            &h.app,
            Command::SetSessionAutoContinue {
                session_id: h.session.clone(),
                auto_continue: Some(false),
            },
        )
        .await;
        h.send(task).await;
        match task {
            "slow" => {
                h.until(|e| matches!(e, Event::TextDelta { .. })).await;
            }
            "edit notes.txt" => {
                h.permission().await;
            }
            _ => {
                h.until(|e| matches!(e, Event::TurnPaused { .. })).await;
            }
        }
        h.app.clock().advance(Duration::from_secs(301));
        tokio::time::sleep(Duration::from_millis(200)).await;
        let preserved = idle_pids_alive(&pids);
        request(
            &h.app,
            Command::Stop {
                session_id: h.session.clone(),
            },
        )
        .await;
        assert_eq!(h.turn_end().await, TurnEnd::Stopped);
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.app.clock().advance(Duration::from_secs(61));
        wait_idle_tree_gone(&pids).await;
        assert_eq!(preserved.len(), 3, "active {task} lost its CLI/MCP subtree");
    }
}

#[tokio::test]
async fn idle_cleanup_preserves_user_servers_and_gives_root_sessions_longer_grace() {
    for server in [false, true] {
        let tree_file = tempfile::NamedTempFile::new().unwrap();
        let path = tree_file.path().display().to_string();
        let mut args = vec!["--idle-tree", &path];
        if server {
            args.push("--idle-listen");
        }
        let mut h = Harness::with_parent(PermissionMode::Ask, &args, server).await;
        let pids = idle_tree(tree_file.path()).await;
        h.send("hello").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
        tokio::time::sleep(Duration::from_millis(50)).await;
        h.app.clock().advance(Duration::from_secs(61));
        tokio::time::sleep(Duration::from_millis(300)).await;
        let preserved = idle_pids_alive(&pids);
        if server {
            request(
                &h.app,
                Command::DeleteSession {
                    session_id: h.session.clone(),
                    force: true,
                },
            )
            .await;
        } else {
            h.app.clock().advance(Duration::from_secs(301));
        }
        wait_idle_tree_gone(&pids).await;
        assert_eq!(
            preserved.len(),
            3,
            "user server/root grace was not preserved"
        );
    }
}

async fn idle_tree(path: &std::path::Path) -> Vec<u32> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok(text) = fs::read_to_string(path) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    return ["root", "worker", "leaf"]
                        .iter()
                        .map(|key| value[key].as_u64().unwrap() as u32)
                        .collect();
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("mock MCP subtree did not start")
}

fn idle_pids_alive(pids: &[u32]) -> Vec<u32> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new().unwrap();
    let ids: Vec<_> = pids.iter().map(|p| Pid::from_u32(*p)).collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&ids),
        true,
        ProcessRefreshKind::nothing(),
    );
    pids.iter()
        .copied()
        .filter(|p| system.process(Pid::from_u32(*p)).is_some())
        .collect()
}

async fn wait_idle_tree_gone(pids: &[u32]) {
    tokio::time::timeout(Duration::from_secs(8), async {
        while !idle_pids_alive(pids).is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the idle CLI/MCP subtree survived cleanup");
}

#[tokio::test]
async fn unknown_agent_is_refused_up_front() {
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let create = Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: None,
        project_path: data.path().to_string_lossy().into_owned(),
        agent_id: Some("nope".into()),
    };
    assert!(app
        .handle(create)
        .await
        .unwrap_err()
        .contains("Unknown agent"));
}

async fn files_an_agent_reads_or_creates_go_to_the_file_widget(version: &str) {
    let mut h = Harness::new(PermissionMode::Ask, &[version]).await;
    h.send("report files").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let results = h.results();
    let ToolResult::File {
        path,
        action,
        preview,
        text,
        ..
    } = &results[0].0
    else {
        panic!("{results:?}")
    };
    assert_eq!(
        (path.as_str(), *action),
        ("notes.txt", henia_protocol::FileAction::Read)
    );
    assert_eq!(preview.as_deref(), Some("alpha\nbeta\n"));
    assert_eq!(text, "alpha\nbeta\n");
    // A created file whose name holds secrets: shown without its content.
    let ToolResult::File {
        path,
        action,
        secret,
        preview,
        diff,
        ..
    } = &results[1].0
    else {
        panic!("{results:?}")
    };
    assert_eq!(
        (path.as_str(), *action),
        (".env", henia_protocol::FileAction::Created)
    );
    assert!(*secret && preview.is_none() && diff.is_none());
}

#[tokio::test]
async fn switching_during_startup_keeps_only_the_new_agents_options() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().into(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    for (id, args) in [
        ("old", vec!["--new-delay-ms", "350"]),
        ("new", vec!["--no-models"]),
    ] {
        request(
            &app,
            Command::SaveCustomAgent {
                agent: CustomAgent {
                    id: id.into(),
                    name: id.into(),
                    command: mock_agent().display().to_string(),
                    args: args.into_iter().map(str::to_string).collect(),
                },
            },
        )
        .await;
    }
    let ResponseData::Session { session } = request(
        &app,
        Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.path().display().to_string(),
            agent_id: Some("old".into()),
        },
    )
    .await
    else {
        panic!("session");
    };
    let id = session.info.id;
    // Let the old process enter its delayed handshake before changing the engine.
    tokio::time::sleep(Duration::from_millis(80)).await;
    request(
        &app,
        Command::ContinueOn {
            session_id: id.clone(),
            target: henia_protocol::RunTarget::Agent {
                agent_id: "new".into(),
                model: None,
            },
        },
    )
    .await;
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Ok((sid, Event::SessionUpdated { session })) = events.recv().await {
                if sid == id
                    && session.engine.agent_id.as_deref() == Some("new")
                    && session.engine.henia_tools == Some(true)
                {
                    break;
                }
            }
        }
    })
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(450)).await;
    let ResponseData::Session { session } =
        request(&app, Command::GetSession { session_id: id }).await
    else {
        panic!("session");
    };
    assert_eq!(session.info.engine.agent_name.as_deref(), Some("new"));
    assert!(session.info.engine.options.is_empty());
    assert_eq!(session.info.model, None);
    app.close().await;
}

#[tokio::test]
async fn an_agents_image_is_a_widget_live_and_when_history_is_opened() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("inline raster").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let result = h
        .seen
        .iter()
        .find_map(|e| match e {
            Event::ToolCallFinished {
                result: ToolResult::Images { images, .. },
                ..
            } => Some(images.clone()),
            _ => None,
        })
        .expect("live image widget");
    assert_eq!(result.len(), 1);
    let ResponseData::Session { session } = request(
        &h.app,
        Command::GetSession {
            session_id: h.session.clone(),
        },
    )
    .await
    else {
        panic!("session")
    };
    assert!(session.messages.iter().any(
        |m| matches!(&m.tool_result, Some(ToolResult::Images {images,..}) if images == &result)
    ));
    assert!(session.history.iter().any(|e| matches!(&e.event, Event::ToolCallFinished { result: ToolResult::Images {images,..},.. } if images == &result)));
    h.app.close().await;
}

#[tokio::test]
async fn video_from_terminal_output_is_persisted_and_readable_after_history_reload() {
    let mut h = Harness::new(PermissionMode::FullAccess, &[]).await;
    let bytes = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
    fs::write(h.project.path().join("output.mp4"), bytes).unwrap();
    h.send("run video").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let videos = h
        .results()
        .into_iter()
        .find_map(|(result, error)| match result {
            ToolResult::Videos { videos, text, .. } => {
                assert!(!error);
                assert!(text.contains("output.mp4"));
                Some(videos)
            }
            _ => None,
        })
        .expect("terminal video widget");
    assert_eq!(videos.len(), 1);
    fs::remove_file(h.project.path().join("output.mp4")).unwrap();
    let snapshot = h.snapshot().await;
    assert!(snapshot.messages.iter().any(|m| matches!(&m.tool_result, Some(ToolResult::Videos {videos: saved,..}) if saved == &videos)));
    let ResponseData::MediaData { data, mime, .. } = request(
        &h.app,
        Command::ReadMedia {
            session_id: h.session.clone(),
            path: videos[0].path.clone(),
            offset: 0,
            length: 262144,
        },
    )
    .await
    else {
        panic!("video bytes");
    };
    assert_eq!(mime, "video/mp4");
    use base64::Engine;
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap(),
        bytes
    );
    h.app.close().await;
}

#[tokio::test]
async fn read_of_incoming_image_does_not_emit_generated_widget_but_new_images_still_do() {
    let mut h = Harness::new(PermissionMode::FullAccess, &[]).await;
    request(
        &h.app,
        Command::SaveAttachment {
            session_id: h.session.clone(),
            name: "incoming.png".into(),
            data: "iVBORw0KGgoAAAANSUhEUgAAAAIAAAAD".into(),
        },
    )
    .await;
    h.send("inline raster").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h
        .results()
        .iter()
        .all(|(r, _)| !matches!(r, ToolResult::Images { .. } | ToolResult::Videos { .. })));
    fs::remove_dir_all(h._data.path().join("attachments").join(&h.session)).unwrap();
    h.send("inline raster").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert!(h
        .results()
        .iter()
        .any(|(r, _)| matches!(r, ToolResult::Images { images,.. } if images.len() == 1)));
    h.app.close().await;
}

#[tokio::test]
async fn a_terminal_folder_relative_to_the_project_runs_there() {
    let mut h = Harness::new(PermissionMode::FullAccess, &[]).await;
    fs::create_dir_all(h.project.path().join("sub")).unwrap();
    h.send("where").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let said = Harness::last_text(&h.snapshot().await);
    let ran_in = fs::canonicalize(said.trim()).unwrap_or_default();
    assert_eq!(
        ran_in,
        fs::canonicalize(h.project.path().join("sub")).unwrap(),
        "{said}"
    );
}

#[tokio::test]
async fn a_second_version_agent_shows_the_terminal_it_ran_itself() {
    let mut h = Harness::new(PermissionMode::Ask, &["--v2"]).await;
    // The answer to every second prompt comes after its work: both orders end the turn.
    for _ in 0..2 {
        h.send("run it").await;
        assert_eq!(h.turn_end().await, TurnEnd::Finished);
    }
    assert_eq!(
        h.count(|e| matches!(e, Event::PermissionRequested { .. })),
        0
    );
    let (result, is_error) = h.results().remove(0);
    assert!(!is_error);
    let ToolResult::Command {
        output, exit_code, ..
    } = result
    else {
        panic!("expected command output, got {result:?}")
    };
    assert_eq!((output.trim(), exit_code), ("hi from terminal", Some(0)));
}

#[tokio::test]
async fn a_question_the_agent_takes_back_goes_away() {
    let mut h = Harness::new(PermissionMode::Ask, &["--v2"]).await;
    h.send("withdraw").await;
    let asked = h.permission().await;
    assert_eq!(asked.command.as_deref(), Some("make it"));
    assert_eq!(asked.title.as_deref(), Some("Run it?"));
    fs::write(h.project.path().join("asked"), "").unwrap();
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let snapshot = h.snapshot().await;
    assert!(snapshot.pending_permission.is_none());
    assert_eq!(
        snapshot.messages.last().unwrap().text,
        "outcome \"cancelled\""
    );
}

#[tokio::test]
async fn work_of_a_child_session_neither_shows_nor_ends_the_turn() {
    let mut h = Harness::new(PermissionMode::Ask, &["--v2"]).await;
    h.send("delegate").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    assert_eq!(
        h.snapshot().await.messages.last().unwrap().text,
        "parent text"
    );
}

/// An agent that speaks both is asked for version 1, unless the user wants the newer one.
#[tokio::test]
async fn an_agent_of_both_versions_is_used_with_the_first() {
    let record = tempfile::NamedTempFile::new().unwrap();
    let path = record.path().display().to_string();
    let mut h = Harness::new(PermissionMode::Ask, &["--both", "--record-rpc", &path]).await;
    h.send("hello").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    let asked: Vec<_> = rpc_log(record.path())
        .iter()
        .filter(|c| c["method"] == "initialize")
        .map(|c| c["params"]["protocolVersion"].clone())
        .collect();
    assert_eq!(asked, [1]);
}

#[tokio::test]
async fn a_call_named_later_is_corrected_in_the_feed_and_the_history() {
    let mut h = Harness::new(PermissionMode::Ask, &[]).await;
    h.send("name it later").await;
    assert_eq!(h.turn_end().await, TurnEnd::Finished);
    // Told once, however often the agent repeats it.
    assert_eq!(
        h.count(
            |e| matches!(e, Event::ToolCallStarted { call_id, title: Some(t), arguments, .. }
            if call_id == "n1" && t == "echo ok" && arguments.contains("Say ok"))
        ),
        1
    );
    assert_eq!(h.count(|e| matches!(e, Event::ToolCallStarted { .. })), 2);
    let snapshot = h.snapshot().await;
    let call = snapshot
        .messages
        .iter()
        .find_map(|m| m.tool_calls.first())
        .unwrap();
    assert!(call.arguments.contains("Say ok"), "{}", call.arguments);
    h.app.close().await;
}
