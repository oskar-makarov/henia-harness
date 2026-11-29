//! The agent knows its budget: the report and the line in the system message come from
//! real readings only, a near limit is told once, the user is asked before a request goes
//! over a hard budget, and a task run starts at once on the next engine of its chain when
//! the first one is known to be out.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    BudgetNoticeKind, BudgetPolicy, Command, Event, HandoffReason, NearLimitAction, NewSchedule,
    PermissionDecision, PermissionKind, PermissionMode, ProviderInput, ProviderKind, ResponseData,
    RunTarget, ScheduleKind, SwitchCause, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    project: TempDir,
    _data: TempDir,
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn henia(provider: &str, model: &str) -> RunTarget {
    RunTarget::Henia {
        provider_id: provider.into(),
        model: model.into(),
    }
}

impl Bench {
    async fn new() -> Self {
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

    async fn provider(&self, id: &str, url: &str) {
        let provider = ProviderInput {
            id: Some(id.into()),
            name: id.into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: url.into(),
            api_key: None,
            role: Default::default(),
        };
        ok(&self.app, Command::SaveProvider { provider }).await;
    }

    async fn session(&self, target: RunTarget) -> String {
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
        ok(
            &self.app,
            Command::SetPermissionMode {
                session_id: session.info.id.clone(),
                mode: PermissionMode::FullAccess,
            },
        )
        .await;
        session.info.id
    }

    async fn send(&self, session: &str, text: &str) {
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

    async fn turn_end(&mut self, session: &str) -> TurnEnd {
        let session = session.to_string();
        match self
            .until(|id, e| id == session && matches!(e, Event::TurnFinished { .. }))
            .await
            .1
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    async fn report(&self, session: &str) -> henia_protocol::BudgetReport {
        match ok(
            &self.app,
            Command::GetBudget {
                session_id: session.into(),
            },
        )
        .await
        {
            ResponseData::Budget { report } => report,
            _ => unreachable!(),
        }
    }

    fn notices(&self) -> Vec<henia_protocol::BudgetNotice> {
        self.seen
            .iter()
            .filter_map(|(_, e)| match e {
                Event::BudgetNotice { notice } => Some(notice.clone()),
                _ => None,
            })
            .collect()
    }
}

fn system_of(body: &serde_json::Value) -> String {
    body["messages"][0]["content"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

#[tokio::test]
async fn nothing_reported_means_no_line_and_unknown_stays_unknown() {
    let mock = MockServer::start(vec![]).await;
    let mut b = Bench::new().await;
    b.provider("p", &mock.url).await;
    let session = b.session(henia("p", "m")).await;
    let report = b.report(&session).await;
    assert_eq!(report.engines.len(), 1);
    assert!(report.engines[0].current && report.engines[0].windows.is_empty());
    assert_eq!(report.engines[0].out_until, None);
    assert_eq!(report.line, None, "no readings and no budget: no line");

    mock.push(Reply::text("Hello."));
    b.send(&session, "hi").await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let sent = system_of(&mock.requests()[0].body);
    assert!(!sent.contains("Budget:"), "{sent}");
    // The model has no prices: what it cost is unknown, not zero.
    let report = b.report(&session).await;
    assert!(report.spent_unknown);
    assert_eq!(report.tokens, 110);
}

#[tokio::test]
async fn a_near_limit_is_told_once_and_the_line_reaches_the_agent() {
    let mock = MockServer::start(vec![]).await;
    mock.set_headers(&[
        ("x-ratelimit-limit-requests", "100"),
        ("x-ratelimit-remaining-requests", "10"),
    ]);
    let mut b = Bench::new().await;
    b.provider("p", &mock.url).await;
    let session = b.session(henia("p", "m")).await;
    for answer in ["One.", "Two.", "Three."] {
        mock.push(Reply::text(answer));
    }
    b.send(&session, "first").await;
    b.turn_end(&session).await;
    assert!(
        b.notices().is_empty(),
        "nothing was read before the first answer"
    );

    let report = b.report(&session).await;
    let requests = &report.engines[0].windows[0];
    assert_eq!(requests.name, "requests");
    assert!((requests.used_percent.unwrap() - 90.0).abs() < 1e-9);
    assert!(report.near);
    let line = report.line.clone().unwrap();
    assert!(line.contains("requests window 90% used"), "{line}");

    b.send(&session, "second").await;
    b.turn_end(&session).await;
    let notices = b.notices();
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert_eq!(notices[0].kind, BudgetNoticeKind::LimitNear);
    assert_eq!(notices[0].window.as_deref(), Some("requests"));
    assert_eq!(notices[0].action, NearLimitAction::Notify);
    // The line is the last message of the request, never in the system message: it
    // changes from request to request and would undo the provider's cached prefix.
    let body = &mock.requests()[1].body;
    let sent = system_of(body);
    assert!(!sent.contains("Budget:"), "{sent}");
    let last = body["messages"].as_array().unwrap().last().unwrap().clone();
    assert_eq!(last["role"], "user");
    assert!(
        last["content"].as_str().unwrap().ends_with(line.as_str()),
        "{last}"
    );

    b.send(&session, "third").await;
    b.turn_end(&session).await;
    assert_eq!(b.notices().len(), 1, "told once per window");
}

#[tokio::test]
async fn going_over_a_hard_budget_asks_the_user_first() {
    let mock = MockServer::start(vec![]).await;
    let mut b = Bench::new().await;
    b.provider("p", &mock.url).await;
    let session = b.session(henia("p", "m")).await;
    let policy = BudgetPolicy {
        max_tokens: Some(120),
        ..Default::default()
    };
    ok(
        &b.app,
        Command::SetBudgetPolicy {
            session_id: Some(session.clone()),
            policy: Some(policy),
        },
    )
    .await;
    let ResponseData::BudgetPolicy { own, .. } = ok(
        &b.app,
        Command::GetBudgetPolicy {
            session_id: Some(session.clone()),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(own);

    let s = session.clone();
    mock.push(Reply::text("Within the budget."));
    b.send(&session, "first").await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    assert!(b.notices().is_empty());
    // 110 of 120 tokens: near, and told so before the next request.
    mock.push(Reply::text("Near it now."));
    b.send(&session, "second").await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    assert!(b
        .notices()
        .iter()
        .any(|n| n.kind == BudgetNoticeKind::BudgetNear && n.budget_tokens == Some(120)));

    // Past the budget: asked before the request, nothing is sent meanwhile.
    b.send(&session, "third").await;
    let asked = b
        .until(|id, e| id == s && matches!(e, Event::PermissionRequested { .. }))
        .await
        .1;
    let Event::PermissionRequested { request } = asked else {
        unreachable!()
    };
    assert_eq!(request.kind, PermissionKind::Budget);
    assert_eq!(request.command.as_deref(), Some("120 tokens"));
    assert_eq!(
        mock.requests().len(),
        2,
        "nothing is sent while the user decides"
    );
    assert!(b
        .notices()
        .iter()
        .any(|n| n.kind == BudgetNoticeKind::BudgetReached));
    ok(
        &b.app,
        Command::ResolvePermission {
            session_id: session.clone(),
            request_id: request.request_id,
            decision: PermissionDecision::Deny,
        },
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Error);
    assert_eq!(mock.requests().len(), 2);

    // Allowed once: the session goes on and is not asked again for this budget.
    mock.push(Reply::text("Allowed."));
    mock.push(Reply::text("Still allowed."));
    b.send(&session, "fourth").await;
    let asked = b
        .until(|id, e| id == s && matches!(e, Event::PermissionRequested { .. }))
        .await
        .1;
    let Event::PermissionRequested { request } = asked else {
        unreachable!()
    };
    ok(
        &b.app,
        Command::ResolvePermission {
            session_id: session.clone(),
            request_id: request.request_id,
            decision: PermissionDecision::AllowOnce,
        },
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    b.send(&session, "fifth").await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let asks = b
        .seen
        .iter()
        .filter(|(_, e)| matches!(e, Event::PermissionRequested { .. }))
        .count();
    assert_eq!(asks, 2);
    assert!(b.report(&session).await.over);
}

#[tokio::test]
async fn a_task_run_starts_on_the_next_engine_when_the_first_is_out() {
    // The first provider said its balance is empty, in an answer that still came through.
    let empty = MockServer::start(vec![]).await;
    empty.set_headers(&[("x-venice-balance-usd", "0")]);
    let other = MockServer::start(vec![]).await;
    let mut b = Bench::new().await;
    b.provider("p1", &empty.url).await;
    b.provider("p2", &other.url).await;
    let session = b.session(henia("p1", "m1")).await;
    empty.push(Reply::text("Last answer before the balance ran out."));
    b.send(&session, "hello").await;
    b.turn_end(&session).await;
    let report = b.report(&session).await;
    assert_eq!(
        report.engines[0].out_until,
        Some(henia_core::budget::NO_RESET)
    );

    other.push(Reply::text("Report written on the second engine."));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    ok(
        &b.app,
        Command::CreateSchedule {
            schedule: NewSchedule {
                session_id: session.clone(),
                prompt: "Write the report".into(),
                name: Some("Report".into()),
                at: Some(now),
                kind: Some(ScheduleKind::Once),
                chain: vec![henia("p1", "m1"), henia("p2", "m2")],
                ..Default::default()
            },
        },
    )
    .await;
    let handoff = match b
        .until(|_, e| matches!(e, Event::EngineHandoff { .. }))
        .await
        .1
    {
        Event::EngineHandoff { handoff } => handoff,
        _ => unreachable!(),
    };
    assert_eq!(handoff.reason, HandoffReason::Chain);
    assert_eq!(handoff.cause, Some(SwitchCause::Balance));
    assert_eq!(handoff.to_engine, "provider:p2");
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    // The empty engine got no request for the task.
    assert_eq!(empty.requests().len(), 1);
    assert_eq!(other.requests().len(), 1);
}

#[tokio::test]
async fn an_agent_near_its_plan_limit_pauses_big_work_until_the_reset() {
    let mut b = Bench::new().await;
    let agent = henia_protocol::CustomAgent {
        id: "mock".into(),
        name: "Mock agent".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").into(),
        args: Vec::new(),
    };
    ok(&b.app, Command::SaveCustomAgent { agent }).await;
    let create = Command::CreateSession {
        group_id: None,
        parent_id: None,
        target: None,
        project_path: b.project.path().to_string_lossy().into_owned(),
        agent_id: Some("mock".into()),
    };
    let ResponseData::Session { session } = ok(&b.app, create).await else {
        panic!("expected a session")
    };
    let session = session.info.id;
    let s = session.clone();
    // The agent starts in the background; its second update carries its options.
    for _ in 0..2 {
        b.until(|id, e| id == s && matches!(e, Event::SessionUpdated { .. }))
            .await;
    }
    ok(
        &b.app,
        Command::SetBudgetPolicy {
            session_id: Some(session.clone()),
            policy: Some(BudgetPolicy {
                near_limit: NearLimitAction::Pause,
                ..Default::default()
            }),
        },
    )
    .await;

    // The agent reports 90 % of its five hour window, resetting in two hours.
    b.send(&session, "busy plan").await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let report = b.report(&session).await;
    let window = &report.engines[0].windows[0];
    assert!((window.used_percent.unwrap() - 90.0).abs() < 1e-9);
    let reset = window.resets_at.expect("the agent said when it resets");

    // The next turn is told once and waits for the reset instead of starting.
    b.send(&session, "hello").await;
    let paused = match b
        .until(|id, e| id == s && matches!(e, Event::TurnPaused { .. }))
        .await
        .1
    {
        Event::TurnPaused { wait } => wait,
        _ => unreachable!(),
    };
    assert_eq!(paused.until, Some(reset));
    assert_eq!(paused.engine, "agent:mock");
    let notices = b.notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(
        (notices[0].kind, notices[0].action),
        (BudgetNoticeKind::LimitNear, NearLimitAction::Pause)
    );
    assert!(!b
        .seen
        .iter()
        .any(|(id, e)| id == &s
            && matches!(e, Event::TextDelta { text, .. } if text.contains("Hello"))));
}
