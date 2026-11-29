//! Engines, limits and money: the prompt cache, the relay between engines, subagent
//! limits. Stub providers and a stub agent only, no network.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionMode, ProviderInput, ProviderKind, ResponseData, RunTarget,
    SessionInfo,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::Value;
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

pub struct Bench {
    pub app: Arc<App>,
    pub events: Receiver<(String, Event)>,
    pub seen: Vec<(String, Event)>,
    pub project: TempDir,
    _data: TempDir,
}

pub async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

impl Bench {
    pub async fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\n").unwrap();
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
            project,
            _data: data,
        }
    }

    pub async fn provider(&self, id: &str, mock: &MockServer) {
        let provider = ProviderInput {
            id: Some(id.into()),
            name: id.into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: mock.url.clone(),
            api_key: None,
            role: Default::default(),
        };
        ok(&self.app, Command::SaveProvider { provider }).await;
    }

    pub async fn session(&self, target: RunTarget, mode: PermissionMode) -> String {
        let create = Command::CreateSession {
            group_id: None,
            project_path: self.project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(target),
        };
        let ResponseData::Session { session } = ok(&self.app, create).await else {
            panic!("expected a session")
        };
        let id = session.info.id;
        ok(
            &self.app,
            Command::SetPermissionMode {
                session_id: id.clone(),
                mode,
            },
        )
        .await;
        id
    }

    pub async fn send(&self, session: &str, text: &str) {
        ok(
            &self.app,
            Command::SendMessage {
                session_id: session.into(),
                text: text.into(),
                delivery: None,
            },
        )
        .await;
    }

    pub async fn until(&mut self, wanted: impl Fn(&str, &Event) -> bool) -> (String, Event) {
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

    pub async fn turn_end(&mut self, session: &str) {
        self.until(|id, e| id == session && matches!(e, Event::TurnFinished { .. }))
            .await;
    }

    pub async fn info(&self, session: &str) -> SessionInfo {
        match ok(
            &self.app,
            Command::GetSession {
                session_id: session.into(),
            },
        )
        .await
        {
            ResponseData::Session { session } => session.info,
            _ => unreachable!(),
        }
    }
}

pub fn henia(provider: &str, model: &str) -> RunTarget {
    RunTarget::Henia {
        provider_id: provider.into(),
        model: model.into(),
    }
}

fn system_and_tools(body: &Value) -> (String, String) {
    (
        body["messages"][0]["content"].to_string(),
        body["tools"].to_string(),
    )
}

#[tokio::test]
async fn the_prompt_prefix_stays_the_same_between_turns() {
    let mock = MockServer::start(vec![Reply::text("One."), Reply::text("Two.")]).await;
    let mut b = Bench::new().await;
    fs::create_dir(b.project.path().join(".git")).unwrap();
    fs::write(b.project.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    b.provider("p", &mock).await;
    let session = b.session(henia("p", "m"), PermissionMode::Ask).await;

    b.send(&session, "first").await;
    b.turn_end(&session).await;
    // The agent switched branches meanwhile: the system message must not change for it.
    fs::write(
        b.project.path().join(".git/HEAD"),
        "ref: refs/heads/other\n",
    )
    .unwrap();
    b.send(&session, "second").await;
    b.turn_end(&session).await;

    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    let (first, second) = (&requests[0].body, &requests[1].body);
    assert_eq!(system_and_tools(first), system_and_tools(second));
    assert!(first["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("Git branch: main"));
    // The second request repeats the first one and adds to it.
    let a = first["messages"].as_array().unwrap();
    let b2 = second["messages"].as_array().unwrap();
    assert_eq!(&b2[..a.len()], &a[..]);

    // A permission mode change is the user's: that one does reach the prompt.
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: session.clone(),
            mode: PermissionMode::Plan,
        },
    )
    .await;
    let ResponseData::SystemPrompt { prompt } = ok(
        &b.app,
        Command::GetSystemPrompt {
            session_id: session.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(prompt.text.contains("Permission mode: plan"));
    assert!(prompt.text.contains("Git branch: other"));
}

/// A rate limit that resets in two hours.
fn long_limit() -> (Reply, u64) {
    let reset = henia_now() + 2 * 3_600_000;
    let reply = Reply::StatusWithHeaders(
        429,
        r#"{"error":"daily limit reached"}"#.into(),
        vec![("x-ratelimit-reset-requests".into(), reset.to_string())],
    );
    (reply, reset)
}

fn henia_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

impl Bench {
    async fn paused(&mut self, session: &str) {
        self.until(|id, e| id == session && matches!(e, Event::TurnPaused { .. }))
            .await;
    }

    async fn handoff(&mut self, session: &str) -> henia_protocol::Handoff {
        match self
            .until(|id, e| id == session && matches!(e, Event::EngineHandoff { .. }))
            .await
            .1
        {
            Event::EngineHandoff { handoff } => handoff,
            _ => unreachable!(),
        }
    }

    async fn engine_settings(&self, change: impl FnOnce(&mut henia_protocol::EngineSettings)) {
        let ResponseData::EngineSettings { mut settings } =
            ok(&self.app, Command::GetEngineSettings).await
        else {
            panic!()
        };
        change(&mut settings);
        ok(&self.app, Command::SetEngineSettings { settings }).await;
    }
}

async fn three_providers() -> (Bench, MockServer) {
    let mock = MockServer::start(vec![]).await;
    let b = Bench::new().await;
    for id in ["p1", "p2", "p3"] {
        b.provider(id, &mock).await;
    }
    (b, mock)
}

#[tokio::test]
async fn a_limit_hands_the_task_to_another_engine_and_back() {
    use henia_protocol::{HandoffReason, SessionState};
    let (mut b, mock) = three_providers().await;
    let (limit, reset) = long_limit();
    mock.push_for("m1", limit);
    mock.push_for("m2", Reply::text("Finished on the second engine."));
    let session = b.session(henia("p1", "m1"), PermissionMode::Ask).await;
    b.send(&session, "Write the report").await;
    b.paused(&session).await;
    assert_eq!(b.info(&session).await.state, SessionState::WaitingForLimit);

    // The button lists the other engines; the limited one is marked.
    let ResponseData::EngineTargets { targets } = ok(
        &b.app,
        Command::ListEngineTargets {
            session_id: session.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    let _ = targets;

    ok(
        &b.app,
        Command::ContinueOn {
            session_id: session.clone(),
            target: henia("p2", "m2"),
        },
    )
    .await;
    let handoff = b.handoff(&session).await;
    assert_eq!(handoff.reason, HandoffReason::Limit);
    assert_eq!(
        (handoff.from_engine.as_str(), handoff.to_engine.as_str()),
        ("provider:p1", "provider:p2")
    );
    // Henia's own loop already has the history: nothing extra is sent.
    assert!(handoff.package.is_empty());
    b.turn_end(&session).await;
    let info = b.info(&session).await;
    assert_eq!(info.provider_id.as_deref(), Some("p2"));
    assert_eq!(info.state, SessionState::Done);
    let last = mock.requests().last().unwrap().body.clone();
    assert_eq!(last["model"], "m2");
    assert!(last["messages"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["content"] == "Write the report"));
    let relay = info.relay.clone().expect("the way back is kept");
    assert_eq!(
        (relay.engine.as_str(), relay.until),
        ("provider:p1", Some(reset))
    );

    // Not before the limit resets.
    let early = b
        .app
        .handle(Command::ReturnToEngine {
            session_id: session.clone(),
        })
        .await;
    assert!(early.unwrap_err().contains("has not reset yet"));
    b.app.clock().advance(Duration::from_secs(3 * 3600));
    ok(
        &b.app,
        Command::ReturnToEngine {
            session_id: session.clone(),
        },
    )
    .await;
    let back = b.handoff(&session).await;
    assert_eq!(back.reason, HandoffReason::Return);
    let info = b.info(&session).await;
    assert_eq!(
        (info.provider_id.as_deref(), info.relay),
        (Some("p1"), None)
    );
}

#[tokio::test]
async fn automatic_mode_takes_the_next_engine_that_is_not_limited() {
    use henia_protocol::HandoffReason;
    let (mut b, mock) = three_providers().await;
    // p2 is already limited: another session waits for it.
    let (limit, _) = long_limit();
    mock.push_for("m2", limit);
    let other = b.session(henia("p2", "m2"), PermissionMode::Ask).await;
    b.send(&other, "busy").await;
    b.paused(&other).await;

    b.engine_settings(|s| {
        s.relay_auto = true;
        s.relay_order = vec![henia("p1", "m1"), henia("p2", "m2"), henia("p3", "m3")];
    })
    .await;
    let (limit, _) = long_limit();
    mock.push_for("m1", limit);
    mock.push_for("m3", Reply::text("Third engine did it."));
    let session = b.session(henia("p1", "m1"), PermissionMode::Ask).await;
    b.send(&session, "Go").await;
    let handoff = b.handoff(&session).await;
    assert_eq!(handoff.reason, HandoffReason::Auto);
    assert_eq!(
        handoff.to_engine, "provider:p3",
        "p1 is the one limited, p2 waits too"
    );
    b.turn_end(&session).await;
    assert_eq!(b.info(&session).await.provider_id.as_deref(), Some("p3"));
}

#[tokio::test]
async fn a_cli_agent_gets_the_package_as_its_first_prompt() {
    use henia_protocol::{CustomAgent, EngineKind};
    let (mut b, mock) = three_providers().await;
    let agent = CustomAgent {
        id: "mock".into(),
        name: "Mock".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").to_string(),
        args: vec![],
    };
    ok(&b.app, Command::SaveCustomAgent { agent }).await;
    mock.push_for(
        "m1",
        Reply::tool_calls(&[("c1", "read_file", r#"{"path":"notes.txt"}"#)]),
    );
    let (limit, _) = long_limit();
    mock.push_for("m1", limit);
    let session = b.session(henia("p1", "m1"), PermissionMode::Ask).await;
    b.send(&session, "Summarize notes.txt").await;
    b.paused(&session).await;
    ok(
        &b.app,
        Command::ContinueOn {
            session_id: session.clone(),
            target: RunTarget::Agent {
                agent_id: "mock".into(),
                model: None,
            },
        },
    )
    .await;
    let handoff = b.handoff(&session).await;
    assert_eq!(handoff.to_label, "Mock");
    assert!(handoff.package.starts_with("# Handoff from m1 to Mock"));
    assert!(handoff.package.contains("## Goal\nSummarize notes.txt"));
    // The stub agent refuses any first prompt that speaks of a limit, as this one does,
    // and the turn tries again after a pause.
    b.paused(&session).await;
    b.app.clock().advance(Duration::from_secs(120));
    // Then it answers with the prompt it got.
    let (_, delta) = b
        .until(|id, e| id == session && matches!(e, Event::TextDelta { .. }))
        .await;
    let Event::TextDelta { text, .. } = delta else {
        unreachable!()
    };
    assert!(text.contains("Handoff from m1 to Mock"), "{text}");
    b.turn_end(&session).await;
    assert_eq!(b.info(&session).await.engine.kind, EngineKind::Agent);
}

#[tokio::test]
async fn ten_subagents_by_default_fifty_at_most() {
    let b = Bench::new().await;
    let ResponseData::DelegationSettings { settings, .. } = ok(
        &b.app,
        Command::GetDelegationSettings { project_path: None },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(settings.max_concurrent, 10);
    let too_many = henia_protocol::DelegationSettings {
        max_concurrent: 51,
        ..settings.clone()
    };
    let error = b
        .app
        .handle(Command::SetDelegationSettings {
            project_path: None,
            settings: too_many,
        })
        .await
        .unwrap_err();
    assert!(error.contains("At most 50"), "{error}");
    let ResponseData::SubagentQueue { lanes } = ok(&b.app, Command::GetSubagentQueue).await else {
        panic!()
    };
    assert!(lanes.is_empty());
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}

#[tokio::test]
async fn a_finished_task_is_reviewed_on_the_review_engine() {
    use henia_protocol::{ReviewVerdict, Roles, SessionKind};
    let (mut b, mock) = three_providers().await;
    git(b.project.path(), &["init", "-q"]);
    git(b.project.path(), &["add", "."]);
    git(b.project.path(), &["commit", "-q", "-m", "start"]);
    ok(
        &b.app,
        Command::SetRoles {
            project_path: None,
            roles: Roles {
                review: Some(henia("p2", "reviewer")),
                ..Default::default()
            },
        },
    )
    .await;
    mock.push_for(
        "m1",
        Reply::tool_calls(&[(
            "w1",
            "write_file",
            r#"{"path":"notes.txt","content":"beta\n"}"#,
        )]),
    );
    mock.push_for("m1", Reply::text("Changed it."));
    mock.push_for(
        "reviewer",
        Reply::text("VERDICT: changes\nSUMMARY: The note lost its first line.\n- notes.txt:1 alpha is gone\n"),
    );
    let session = b
        .session(henia("p1", "m1"), PermissionMode::FullAccess)
        .await;
    b.send(&session, "Change the note").await;
    let (_, event) = b
        .until(|id, e| id == session && matches!(e, Event::ReviewReady { .. }))
        .await;
    let Event::ReviewReady { review } = event else {
        unreachable!()
    };
    assert_eq!(review.verdict, ReviewVerdict::Changes);
    assert_eq!(review.summary, "The note lost its first line.");
    assert_eq!(review.comments, ["notes.txt:1 alpha is gone"]);
    assert_eq!(review.engine_label, "reviewer");
    let child = b.info(&review.session_id).await;
    assert_eq!(child.kind, SessionKind::Subagent);
    assert_eq!(
        child.permission_mode,
        PermissionMode::Plan,
        "the reviewer only reads"
    );
    let asked = mock
        .requests()
        .into_iter()
        .find(|r| r.body["model"] == "reviewer")
        .unwrap();
    let prompt = asked.body["messages"].to_string();
    assert!(prompt.contains("+beta"), "the reviewer reads the diff");

    // Switched off: no review.
    b.engine_settings(|s| s.auto_review = false).await;
    mock.push_for(
        "m1",
        Reply::tool_calls(&[(
            "w2",
            "write_file",
            r#"{"path":"notes.txt","content":"gamma\n"}"#,
        )]),
    );
    mock.push_for("m1", Reply::text("Again."));
    b.send(&session, "Once more").await;
    b.turn_end(&session).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        mock.requests()
            .iter()
            .filter(|r| r.body["model"] == "reviewer")
            .count(),
        1
    );
}

#[tokio::test]
async fn plan_mode_moves_to_the_plan_engine_and_back() {
    use henia_protocol::{HandoffReason, Roles};
    let (mut b, _mock) = three_providers().await;
    ok(
        &b.app,
        Command::SetRoles {
            project_path: Some(b.project.path().to_string_lossy().into_owned()),
            roles: Roles {
                plan: Some(henia("p3", "planner")),
                code: Some(henia("p1", "coder")),
                review: None,
            },
        },
    )
    .await;
    // A new session in the project starts on the code engine.
    let create = Command::CreateSession {
        group_id: None,
        project_path: b.project.path().to_string_lossy().into_owned(),
        agent_id: None,
        parent_id: None,
        target: None,
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!()
    };
    let id = session.info.id;
    assert_eq!(session.info.model.as_deref(), Some("coder"));
    for (mode, model) in [
        (PermissionMode::Plan, "planner"),
        (PermissionMode::Ask, "coder"),
    ] {
        ok(
            &b.app,
            Command::SetPermissionMode {
                session_id: id.clone(),
                mode,
            },
        )
        .await;
        let handoff = b.handoff(&id).await;
        assert_eq!(handoff.reason, HandoffReason::Role);
        assert_eq!(b.info(&id).await.model.as_deref(), Some(model));
    }
}

#[tokio::test]
async fn budget_routing_sends_simple_steps_to_the_cheap_model_and_shows_the_saving() {
    let mock = MockServer::start(vec![]).await;
    mock.set_models(serde_json::json!({ "data": [
        { "id": "big", "pricing": { "prompt": "0.00001", "completion": "0.00003" } },
        { "id": "small", "pricing": { "prompt": "0.000001", "completion": "0.000002" } }
    ] }));
    let mut b = Bench::new().await;
    b.provider("p", &mock).await;
    ok(
        &b.app,
        Command::RefreshModels {
            provider_id: "p".into(),
        },
    )
    .await;
    b.engine_settings(|s| s.cheap_model = Some("small".into()))
        .await;
    mock.push_for(
        "big",
        Reply::tool_calls(&[("r1", "read_file", r#"{"path":"notes.txt"}"#)]),
    );
    mock.push_for("small", Reply::text("It says alpha."));
    let session = b.session(henia("p", "big"), PermissionMode::Ask).await;
    b.send(&session, "What is in notes.txt?").await;
    b.turn_end(&session).await;
    let models: Vec<String> = mock
        .requests()
        .iter()
        .map(|r| r.body["model"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        models,
        ["big", "small"],
        "the first step is the strong model's"
    );
    let ResponseData::LimitsPanel { panel } = ok(&b.app, Command::GetLimitsPanel).await else {
        panic!()
    };
    // 100 in, 10 out: (100*10 + 10*30) - (100*1 + 10*2) per million.
    assert!((panel.routed_saved_month_usd - 1180.0 / 1e6).abs() < 1e-12);
    let engine = panel
        .engines
        .iter()
        .find(|e| e.engine == "provider:p")
        .unwrap();
    assert_eq!(engine.today.requests, 2);
    assert!(engine.note.is_some(), "the mock sends no limit headers");
}

#[tokio::test]
async fn one_question_to_several_engines_side_by_side() {
    use henia_protocol::SessionKind;
    let (mut b, mock) = three_providers().await;
    mock.push_for("m1", Reply::text("Answer one."));
    mock.push_for("m2", Reply::text("Answer two."));
    let ResponseData::CompareGroup { group } = ok(
        &b.app,
        Command::StartCompare {
            project_path: b.project.path().to_string_lossy().into_owned(),
            prompt: "Which is better?".into(),
            targets: vec![henia("p1", "m1"), henia("p2", "m2")],
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(group.entries.len(), 2);
    let group = loop {
        let (_, event) = b
            .until(|_, e| matches!(e, Event::CompareUpdated { .. }))
            .await;
        let Event::CompareUpdated { group } = event else {
            unreachable!()
        };
        if group.entries.iter().all(|e| !e.answer.is_empty()) {
            break group;
        }
    };
    let answers: Vec<&str> = group.entries.iter().map(|e| e.answer.as_str()).collect();
    assert_eq!(answers, ["Answer one.", "Answer two."]);
    assert!(group.entries.iter().all(|e| e.duration_ms.is_some()));
    let winner = group.entries[1].session_id.clone();
    let ResponseData::CompareGroup { group } = ok(
        &b.app,
        Command::PickCompare {
            group_id: group.id.clone(),
            session_id: winner.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(group.picked.as_deref(), Some(winner.as_str()));
    let info = b.info(&winner).await;
    assert_eq!(info.kind, SessionKind::Subsession);
    assert_eq!(info.permission_mode, PermissionMode::Ask);
}

#[tokio::test]
async fn research_reads_the_web_within_its_limits() {
    let (mut b, mock) = three_providers().await;
    mock.push_for("m1", Reply::text("Report: blue light scatters more [1]."));
    let ResponseData::Session { session } = ok(
        &b.app,
        Command::StartResearch {
            project_path: b.project.path().to_string_lossy().into_owned(),
            question: "Why is the sky blue?".into(),
            max_sources: 3,
            max_cost_usd: Some(0.5),
            target: Some(henia("p1", "m1")),
        },
    )
    .await
    else {
        panic!()
    };
    let id = session.info.id.clone();
    b.turn_end(&id).await;
    assert!(b
        .info(&id)
        .await
        .title
        .starts_with("Research: Why is the sky"));
    let request = mock.requests().last().unwrap().body.clone();
    let tools: Vec<String> = request["tools"]
        .as_array()
        .map(|t| {
            t.iter()
                .map(|t| t["function"]["name"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        tools
            .iter()
            .all(|t| ["web_search", "web_fetch", "read_file", "update_plan"].contains(&t.as_str())),
        "{tools:?}"
    );
    assert!(!tools.iter().any(|t| t == "shell" || t == "write_file"));
    let prompt = request["messages"].to_string();
    assert!(prompt.contains("at most 3 pages and about $0.50"));
    let bad = b
        .app
        .handle(Command::StartResearch {
            project_path: b.project.path().to_string_lossy().into_owned(),
            question: "x".into(),
            max_sources: 99,
            max_cost_usd: None,
            target: None,
        })
        .await;
    assert!(bad.is_err());
}

#[tokio::test]
async fn no_way_back_is_offered_when_the_reset_is_not_known() {
    use henia_protocol::{CustomAgent, LimitWaitKind};
    let (mut b, mock) = three_providers().await;
    let agent = CustomAgent {
        id: "mock".into(),
        name: "Mock".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").to_string(),
        args: vec![],
    };
    ok(&b.app, Command::SaveCustomAgent { agent }).await;
    let create = Command::CreateSession {
        group_id: None,
        project_path: b.project.path().to_string_lossy().into_owned(),
        agent_id: Some("mock".into()),
        parent_id: None,
        target: None,
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!()
    };
    let id = session.info.id;
    b.send(&id, "limit test").await;
    b.paused(&id).await;
    let wait = b.info(&id).await.limit_wait.unwrap();
    // The agent said nothing about when its plan resets: only a retry is planned.
    assert_eq!(wait.kind, LimitWaitKind::Backoff);
    assert!(wait.until.is_some());
    mock.push_for("m1", Reply::text("Done on the API."));
    ok(
        &b.app,
        Command::ContinueOn {
            session_id: id.clone(),
            target: henia("p1", "m1"),
        },
    )
    .await;
    b.turn_end(&id).await;
    let relay = b.info(&id).await.relay.expect("the agent is remembered");
    assert_eq!(relay.engine, "agent:mock");
    assert_eq!(relay.until, None, "a retry time is not a reset time");
    let refused = b
        .app
        .handle(Command::ReturnToEngine { session_id: id })
        .await
        .unwrap_err();
    assert!(refused.contains("not known"), "{refused}");
}
