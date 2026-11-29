//! Limit waits and schedules, on a clock the tests move forward instead of sleeping.

use std::fs;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, Event, LimitWait, LimitWaitKind, NewSchedule, PermissionDecision,
    PermissionMode, ProviderInput, ProviderKind, ResponseData, RunTarget, Schedule, SessionInfo,
    SessionState, ToolResult, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

const HOUR: Duration = Duration::from_secs(3600);

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    mock: MockServer,
    session: String,
    project: TempDir,
    data: TempDir,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A rate limit that resets in two hours.
fn long_limit() -> (Reply, u64) {
    let reset = now_ms() + 2 * 3_600_000;
    let reply = Reply::StatusWithHeaders(
        429,
        r#"{"error":"daily limit reached"}"#.into(),
        vec![("x-ratelimit-reset-requests".into(), reset.to_string())],
    );
    (reply, reset)
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn open(data: &TempDir) -> Arc<App> {
    App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap()
}

async fn add_provider(app: &App, id: &str, mock: &MockServer) {
    let provider = ProviderInput {
        id: Some(id.into()),
        name: id.into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: mock.url.clone(),
        api_key: None,
        role: Default::default(),
    };
    ok(app, Command::SaveProvider { provider }).await;
}

async fn new_session(app: &App, project: &TempDir, provider: &str, mode: PermissionMode) -> String {
    let create = Command::CreateSession {
        group_id: None,
        project_path: project.path().to_string_lossy().into_owned(),
        agent_id: None,
        parent_id: None,
        target: Some(RunTarget::Henia {
            provider_id: provider.into(),
            model: "m".into(),
        }),
    };
    let ResponseData::Session { session } = ok(app, create).await else {
        panic!("expected a session")
    };
    let id = session.info.id;
    ok(
        app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode,
        },
    )
    .await;
    id
}

impl Bench {
    async fn new(mode: PermissionMode, replies: Vec<Reply>) -> Self {
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\n").unwrap();
        let app = open(&data);
        let events = app.subscribe();
        add_provider(&app, "p", &mock).await;
        let session = new_session(&app, &project, "p", mode).await;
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

    async fn send(&self, session: &str, text: &str) -> Option<String> {
        let command = Command::SendMessage {
            session_id: session.into(),
            text: text.into(),
            delivery: None,
        };
        match ok(&self.app, command).await {
            ResponseData::MessageAccepted { queue_id } => queue_id,
            other => panic!("unexpected response {other:?}"),
        }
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

    async fn paused(&mut self, session: &str) -> LimitWait {
        match self
            .until(|id, e| id == session && matches!(e, Event::TurnPaused { .. }))
            .await
            .1
        {
            Event::TurnPaused { wait } => wait,
            _ => unreachable!(),
        }
    }

    async fn turn_end(&mut self, session: &str) -> TurnEnd {
        match self
            .until(|id, e| id == session && matches!(e, Event::TurnFinished { .. }))
            .await
            .1
        {
            Event::TurnFinished { reason, .. } => reason,
            _ => unreachable!(),
        }
    }

    async fn info(&self, session: &str) -> SessionInfo {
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

    /// Nothing more happens for a moment: the events seen meanwhile.
    async fn quiet(&mut self) -> Vec<Event> {
        let mut got = Vec::new();
        while let Ok(Ok((id, event))) =
            tokio::time::timeout(Duration::from_millis(300), self.events.recv()).await
        {
            self.seen.push((id, event.clone()));
            got.push(event);
        }
        got
    }

    fn count(&self, wanted: impl Fn(&Event) -> bool) -> usize {
        self.seen.iter().filter(|(_, e)| wanted(e)).count()
    }

    fn sent(&self, n: usize) -> Vec<Value> {
        self.mock.requests()[n].body["messages"]
            .as_array()
            .unwrap()
            .clone()
    }

    async fn schedules(&self) -> Vec<Schedule> {
        match ok(&self.app, Command::ListSchedules { session_id: None }).await {
            ResponseData::Schedules { schedules } => schedules,
            _ => unreachable!(),
        }
    }

    async fn schedule(&self, delay: Option<u32>, every: Option<u32>) -> Schedule {
        let new = NewSchedule {
            session_id: self.session.clone(),
            prompt: "check the work".into(),
            at: None,
            delay_minutes: delay,
            every_minutes: every,
            max_runs: None,
            expires_at: None,
            ..Default::default()
        };
        match ok(&self.app, Command::CreateSchedule { schedule: new }).await {
            ResponseData::Schedule { schedule } => schedule,
            _ => unreachable!(),
        }
    }
}

fn content(message: &Value) -> String {
    message["content"].as_str().unwrap_or_default().to_string()
}

#[tokio::test]
async fn long_limit_pauses_and_continues_the_same_turn() {
    let (limit, reset) = long_limit();
    let replies = vec![
        call("c1", "read_file", json!({ "path": "notes.txt" })),
        limit,
        Reply::text("Done."),
    ];
    let mut b = Bench::new(PermissionMode::Ask, replies).await;
    let session = b.session.clone();
    b.send(&session, "Read it").await;
    let wait = b.paused(&session).await;
    assert_eq!(
        (wait.kind, wait.until, wait.attempt),
        (LimitWaitKind::Reset, Some(reset), 1)
    );
    assert_eq!(wait.message, "daily limit reached");
    let info = b.info(&session).await;
    assert_eq!(info.state, SessionState::WaitingForLimit);
    assert_eq!(info.limit_wait, Some(wait));
    assert_eq!(
        b.count(|e| matches!(e, Event::TurnFinished { .. })),
        0,
        "the turn is paused, not ended"
    );

    // Messages sent meanwhile wait for the turn to go on.
    assert!(b.send(&session, "Also this").await.is_some());
    b.app.clock().advance(3 * HOUR);
    b.until(|id, e| id == session && matches!(e, Event::TurnResumed { manual: false }))
        .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);

    // The read ran once; the step after it was asked again with the same history.
    assert_eq!(
        b.count(|e| matches!(e, Event::ToolCallStarted { call_id, .. } if call_id == "c1")),
        1
    );
    assert_eq!(b.mock.requests().len(), 3);
    let resumed = b.sent(2);
    assert_eq!(content(&resumed[resumed.len() - 2]), "alpha\n");
    assert_eq!(content(resumed.last().unwrap()), "Also this");
    let info = b.info(&session).await;
    assert_eq!((info.state, info.limit_wait), (SessionState::Done, None));
}

#[tokio::test]
async fn a_wait_survives_a_restart() {
    let (limit, _) = long_limit();
    let mut b = Bench::new(PermissionMode::Ask, vec![limit, Reply::text("Back.")]).await;
    let session = b.session.clone();
    b.send(&session, "Go").await;
    b.paused(&session).await;

    let app = open(&b.data);
    let mut events = app.subscribe();
    let info = match ok(
        &app,
        Command::GetSession {
            session_id: session.clone(),
        },
    )
    .await
    {
        ResponseData::Session { session } => session.info,
        _ => unreachable!(),
    };
    assert_eq!(info.state, SessionState::WaitingForLimit);
    assert!(info.limit_wait.is_some());
    app.clock().advance(3 * HOUR);
    loop {
        let (id, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if id == session
            && matches!(
                event,
                Event::TurnFinished {
                    reason: TurnEnd::Finished,
                    ..
                }
            )
        {
            break;
        }
    }
    assert_eq!(b.mock.requests().len(), 2);
}

#[tokio::test]
async fn limit_without_a_reset_time_backs_off() {
    let busy = || Reply::Status(429, r#"{"error":"busy"}"#.into());
    let mut b = Bench::new(
        PermissionMode::Ask,
        vec![busy(), busy(), busy(), busy(), Reply::text("Ok.")],
    )
    .await;
    let session = b.session.clone();
    let before = b.app.clock().now_ms();
    b.send(&session, "Go").await;
    let wait = b.paused(&session).await;
    assert_eq!((wait.kind, wait.attempt), (LimitWaitKind::Backoff, 1));
    let until = wait.until.unwrap();
    assert!(
        until >= before + 60_000 && until < before + 120_000,
        "{}",
        until - before
    );
    b.app.clock().advance(Duration::from_secs(120));
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
}

#[tokio::test]
async fn automatic_retries_after_a_limit_stop_at_the_set_number() {
    let busy = || Reply::Status(429, r#"{"error":"busy"}"#.into());
    let mut b = Bench::new(PermissionMode::Ask, (0..40).map(|_| busy()).collect()).await;
    let session = b.session.clone();
    let settings = henia_protocol::LimitSettings {
        auto_continue: true,
        max_wait_minutes: 24 * 60,
        max_attempts: 2,
    };
    ok(&b.app, Command::SetLimitSettings { settings }).await;
    b.send(&session, "Go").await;
    for attempt in 1..=2 {
        let wait = b.paused(&session).await;
        assert_eq!(wait.attempt, attempt);
        assert!(wait.until.is_some(), "try {attempt} continues by itself");
        b.app.clock().advance(Duration::from_secs(10 * 60));
    }
    // The third limit in a row waits for the user: no request goes out by itself.
    let wait = b.paused(&session).await;
    assert_eq!((wait.attempt, wait.until), (3, None));
    let sent = b.mock.requests().len();
    b.app.clock().advance(5 * HOUR);
    assert!(b
        .quiet()
        .await
        .iter()
        .all(|e| !matches!(e, Event::TurnResumed { .. })));
    assert_eq!(b.mock.requests().len(), sent);
}

#[test]
fn limit_settings_saved_before_the_retry_cap_keep_their_values() {
    let old: henia_protocol::LimitSettings =
        serde_json::from_str(r#"{"auto_continue":false,"max_wait_minutes":60}"#).unwrap();
    assert_eq!(
        (old.auto_continue, old.max_wait_minutes, old.max_attempts),
        (false, 60, henia_protocol::DEFAULT_LIMIT_ATTEMPTS)
    );
}

#[tokio::test]
async fn missing_balance_waits_for_the_user() {
    let replies = vec![
        Reply::Status(402, r#"{"error":"Insufficient balance"}"#.into()),
        Reply::text("Thanks."),
    ];
    let mut b = Bench::new(PermissionMode::Ask, replies).await;
    let session = b.session.clone();
    b.send(&session, "Go").await;
    let wait = b.paused(&session).await;
    assert_eq!((wait.kind, wait.until), (LimitWaitKind::Balance, None));
    b.app.clock().advance(10 * HOUR);
    assert!(
        b.quiet().await.is_empty(),
        "nothing to wait for: it stays paused"
    );
    assert_eq!(b.info(&session).await.state, SessionState::NeedsBalance);

    ok(
        &b.app,
        Command::ContinueNow {
            session_id: session.clone(),
        },
    )
    .await;
    b.until(|id, e| id == session && matches!(e, Event::TurnResumed { manual: true }))
        .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
}

#[tokio::test]
async fn continue_early_cancel_and_auto_continue_off() {
    let (first, _) = long_limit();
    let (second, _) = long_limit();
    let (third, _) = long_limit();
    let mut b = Bench::new(
        PermissionMode::Ask,
        vec![first, Reply::text("Early."), second, third],
    )
    .await;
    let session = b.session.clone();

    b.send(&session, "One").await;
    b.paused(&session).await;
    ok(
        &b.app,
        Command::ContinueNow {
            session_id: session.clone(),
        },
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);

    b.send(&session, "Two").await;
    b.paused(&session).await;
    ok(
        &b.app,
        Command::CancelWait {
            session_id: session.clone(),
        },
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Stopped);
    assert_eq!(b.info(&session).await.state, SessionState::Idle);
    let not_waiting = Command::ContinueNow {
        session_id: session.clone(),
    };
    assert!(b.app.handle(not_waiting).await.is_err());

    // Without auto-continue the wait has no end of its own.
    let off = Command::SetSessionAutoContinue {
        session_id: session.clone(),
        auto_continue: Some(false),
    };
    ok(&b.app, off).await;
    // The second limit is still remembered for this provider until the user continues.
    b.send(&session, "Three").await;
    let wait = b.paused(&session).await;
    assert_eq!(wait.until, None);
    b.app.clock().advance(5 * HOUR);
    assert!(b
        .quiet()
        .await
        .iter()
        .all(|e| !matches!(e, Event::TurnResumed { .. })));
}

#[tokio::test]
async fn sessions_on_the_same_provider_wait_together() {
    let (limit, reset) = long_limit();
    let mut b = Bench::new(PermissionMode::Ask, vec![limit, Reply::text("A done.")]).await;
    let other = MockServer::start(vec![Reply::text("C done.")]).await;
    add_provider(&b.app, "q", &other).await;
    let a = b.session.clone();
    let same = new_session(&b.app, &b.project, "p", PermissionMode::Ask).await;
    let elsewhere = new_session(&b.app, &b.project, "q", PermissionMode::Ask).await;

    b.send(&a, "A").await;
    b.paused(&a).await;
    b.send(&same, "B").await;
    let wait = b.paused(&same).await;
    assert_eq!(wait.until, Some(reset));
    assert!(wait.message.contains("Another session"));
    assert_eq!(
        b.mock.requests().len(),
        1,
        "the second session did not call the limited provider"
    );

    b.send(&elsewhere, "C").await;
    assert_eq!(b.turn_end(&elsewhere).await, TurnEnd::Finished);

    b.mock.push(Reply::text("B done."));
    b.app.clock().advance(3 * HOUR);
    assert_eq!(b.turn_end(&a).await, TurnEnd::Finished);
    assert_eq!(b.turn_end(&same).await, TurnEnd::Finished);
}

#[tokio::test]
async fn a_waiting_child_shows_in_its_parent() {
    let (limit, _) = long_limit();
    let delegate = call(
        "d1",
        "delegate",
        json!({ "tasks": [{ "task": "work", "title": "Worker", "target": "henia:p:child" }] }),
    );
    let mut b = Bench::new(
        PermissionMode::Ask,
        vec![delegate, Reply::text("Parent done.")],
    )
    .await;
    b.mock.push_for("child", limit);
    b.mock.push_for("child", Reply::text("Child done."));
    let parent = b.session.clone();
    b.send(&parent, "Go").await;
    let (_, output) = b
        .until(|id, e| {
            id == parent && matches!(e, Event::ToolCallOutput { call_id, .. } if call_id == "d1")
        })
        .await;
    let Event::ToolCallOutput { chunk, .. } = output else {
        unreachable!()
    };
    assert!(
        chunk.contains("\"Worker\" waits for a limit of provider:p until"),
        "{chunk}"
    );
    b.app.clock().advance(3 * HOUR);
    assert_eq!(b.turn_end(&parent).await, TurnEnd::Finished);
    let result = b.seen.iter().find_map(|(_, e)| match e {
        Event::ToolCallFinished {
            call_id,
            result: ToolResult::Text { text },
            ..
        } if call_id == "d1" => Some(text.clone()),
        _ => None,
    });
    assert!(result.unwrap().contains("Child done."));
}

#[tokio::test]
async fn external_agent_limit_is_retried_with_the_same_prompt() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = open(&data);
    let mut events = app.subscribe();
    let agent = CustomAgent {
        id: "mock".into(),
        name: "Mock".into(),
        command: env!("CARGO_BIN_EXE_mock_acp").to_string(),
        args: vec![],
    };
    ok(&app, Command::SaveCustomAgent { agent }).await;
    let create = Command::CreateSession {
        group_id: None,
        project_path: project.path().to_string_lossy().into_owned(),
        agent_id: Some("mock".into()),
        parent_id: None,
        target: None,
    };
    let ResponseData::Session { session } = ok(&app, create).await else {
        panic!()
    };
    let id = session.info.id;
    let send = Command::SendMessage {
        session_id: id.clone(),
        text: "limit test".into(),
        delivery: None,
    };
    ok(&app, send).await;
    let mut paused = None;
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::TurnPaused { wait } if sid == id => paused = Some(wait),
            Event::TurnFinished { reason, .. } if sid == id => {
                assert_eq!(reason, TurnEnd::Finished);
                break;
            }
            Event::TextDelta { text, .. } if sid == id => assert!(text.contains("limit test")),
            _ => {}
        }
        if paused.is_some() && paused.as_ref().unwrap().attempt == 1 {
            let wait = paused.take().unwrap();
            assert_eq!(
                (wait.kind, wait.engine.as_str()),
                (LimitWaitKind::Backoff, "agent:mock")
            );
            assert!(wait.message.contains("Usage limit reached"));
            app.clock().advance(Duration::from_secs(120));
        }
    }
}

#[tokio::test]
async fn schedule_once_runs_and_is_counted_apart() {
    let mut b = Bench::new(PermissionMode::Ask, vec![Reply::text("Checked.")]).await;
    let schedule = b.schedule(Some(30), None).await;
    assert_eq!(b.schedules().await.len(), 1);
    b.app.clock().advance(Duration::from_secs(31 * 60));
    let session = b.session.clone();
    b.until(
        |_, e| matches!(e, Event::ScheduleFired { schedule_id } if *schedule_id == schedule.id),
    )
    .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    assert_eq!(content(b.sent(0).last().unwrap()), "check the work");
    // The user's one-off task stays in the list as done, with its run.
    let kept = b.schedules().await;
    assert!(kept.len() == 1 && kept[0].done && kept[0].history.len() == 1);

    let ResponseData::Usage { report } = ok(&b.app, Command::GetUsage { session_id: None }).await
    else {
        panic!()
    };
    assert_eq!(report.by_schedule.len(), 1);
    assert_eq!(report.by_schedule[0].key, schedule.id);
    let ResponseData::UsageSummary { summary } = ok(&b.app, Command::GetUsageSummary).await else {
        panic!()
    };
    assert_eq!(summary.today.requests, 1);
    assert_eq!(summary.running_sessions, 0);
    assert!(b.count(|e| matches!(e, Event::UsageSummaryUpdated { .. })) > 0);
}

#[tokio::test]
async fn repeating_schedule_folds_missed_runs() {
    let mut b = Bench::new(
        PermissionMode::Ask,
        vec![Reply::text("One."), Reply::text("Two.")],
    )
    .await;
    b.schedule(None, Some(60)).await;
    let session = b.session.clone();
    // Five hours pass: one run, not five.
    b.app.clock().advance(5 * HOUR);
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    b.quiet().await;
    assert_eq!(b.count(|e| matches!(e, Event::ScheduleFired { .. })), 1);
    let schedule = b.schedules().await.remove(0);
    assert_eq!(schedule.runs, 1);
    assert!(schedule.next_run > b.app.clock().now_ms());
    b.app.clock().advance(Duration::from_secs(61 * 60));
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    assert_eq!(b.count(|e| matches!(e, Event::ScheduleFired { .. })), 2);

    let too_often = NewSchedule {
        session_id: session.clone(),
        prompt: "spam".into(),
        at: None,
        delay_minutes: None,
        every_minutes: Some(0),
        max_runs: None,
        expires_at: None,
        ..Default::default()
    };
    assert!(b
        .app
        .handle(Command::CreateSchedule {
            schedule: too_often
        })
        .await
        .is_err());
}

#[tokio::test]
async fn schedule_waits_for_a_busy_session() {
    let replies = vec![
        call("c1", "shell", json!({ "command": "echo hi" })),
        Reply::text("Ran."),
        Reply::text("Checked."),
    ];
    let mut b = Bench::new(PermissionMode::Ask, replies).await;
    let session = b.session.clone();
    b.send(&session, "Run").await;
    let (_, event) = b
        .until(|_, e| matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    b.schedule(Some(10), None).await;
    b.app.clock().advance(Duration::from_secs(11 * 60));
    assert!(
        b.quiet()
            .await
            .iter()
            .all(|e| !matches!(e, Event::ScheduleFired { .. })),
        "busy: not yet"
    );

    let resolve = Command::ResolvePermission {
        session_id: session.clone(),
        request_id: request.request_id,
        decision: PermissionDecision::AllowOnce,
    };
    ok(&b.app, resolve).await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    // The turn ended, so the due schedule runs now.
    b.until(|_, e| matches!(e, Event::ScheduleFired { .. }))
        .await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
}

#[tokio::test]
async fn schedules_survive_a_restart_and_can_be_cancelled() {
    let b = Bench::new(PermissionMode::Ask, vec![Reply::text("After restart.")]).await;
    let kept = b.schedule(Some(60), None).await;
    let dropped = b.schedule(Some(60), None).await;
    ok(
        &b.app,
        Command::CancelSchedule {
            schedule_id: dropped.id.clone(),
        },
    )
    .await;

    let app = open(&b.data);
    let mut events = app.subscribe();
    app.clock().advance(Duration::from_secs(61 * 60));
    let mut fired = Vec::new();
    loop {
        let (id, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if let Event::ScheduleFired { schedule_id } = &event {
            fired.push(schedule_id.clone());
        }
        if id == b.session && matches!(event, Event::TurnFinished { .. }) {
            break;
        }
    }
    assert_eq!(fired, [kept.id]);
}

#[tokio::test]
async fn agent_schedules_with_the_users_consent() {
    let tool = call(
        "s1",
        "schedule",
        json!({ "action": "create", "prompt": "look again", "delay_minutes": 120 }),
    );
    let mut b = Bench::new(PermissionMode::Ask, vec![tool, Reply::text("Will do.")]).await;
    let session = b.session.clone();
    b.send(&session, "Check back in two hours").await;
    let (_, event) = b
        .until(|_, e| matches!(e, Event::PermissionRequested { .. }))
        .await;
    let Event::PermissionRequested { request } = event else {
        unreachable!()
    };
    assert_eq!(request.tool, "schedule");
    assert!(request.command.unwrap().contains("look again"));
    let resolve = Command::ResolvePermission {
        session_id: session.clone(),
        request_id: request.request_id,
        decision: PermissionDecision::AllowOnce,
    };
    ok(&b.app, resolve).await;
    assert_eq!(b.turn_end(&session).await, TurnEnd::Finished);
    let schedules = b.schedules().await;
    assert_eq!(schedules.len(), 1);
    assert_eq!(schedules[0].created_by, "agent");
}

#[tokio::test]
async fn an_agent_cancels_only_its_own_schedules() {
    let mut b = Bench::new(PermissionMode::Ask, vec![]).await;
    let a = b.session.clone();
    let other = new_session(&b.app, &b.project, "p", PermissionMode::Ask).await;
    let mine = b.schedule(Some(60), None).await;
    let new = NewSchedule {
        session_id: other.clone(),
        prompt: "theirs".into(),
        at: None,
        delay_minutes: Some(60),
        every_minutes: None,
        max_runs: None,
        expires_at: None,
        ..Default::default()
    };
    let ResponseData::Schedule { schedule: theirs } =
        ok(&b.app, Command::CreateSchedule { schedule: new }).await
    else {
        panic!()
    };
    let cancel = |id: &str, schedule: &str| {
        call(
            id,
            "schedule",
            json!({ "action": "cancel", "schedule_id": schedule }),
        )
    };
    b.mock.push(cancel("x1", &theirs.id));
    b.mock.push(cancel("x2", &mine.id));
    b.mock.push(Reply::text("Done."));
    b.send(&a, "Clean up").await;
    assert_eq!(b.turn_end(&a).await, TurnEnd::Finished);
    let results: Vec<(String, bool)> = b
        .seen
        .iter()
        .filter_map(|(_, e)| match e {
            Event::ToolCallFinished {
                result: ToolResult::Text { text },
                is_error,
                ..
            } => Some((text.clone(), *is_error)),
            _ => None,
        })
        .collect();
    assert!(results[0].1, "another session's schedule: {results:?}");
    assert!(!results[1].1, "its own: {results:?}");
    // Read back from the store: the other session's schedule is still there.
    let ids: Vec<String> = b.schedules().await.into_iter().map(|s| s.id).collect();
    assert_eq!(ids, std::slice::from_ref(&theirs.id));

    // In plan mode the agent cancels nothing, not even its own.
    let mine = b.schedule(Some(60), None).await;
    ok(
        &b.app,
        Command::SetPermissionMode {
            session_id: a.clone(),
            mode: PermissionMode::Plan,
        },
    )
    .await;
    b.mock.push(cancel("x3", &mine.id));
    b.mock.push(Reply::text("Done."));
    b.send(&a, "Clean up again").await;
    assert_eq!(b.turn_end(&a).await, TurnEnd::Finished);
    assert_eq!(b.schedules().await.len(), 2);
}
