//! Tasks: schedules with a chain of engines. A run goes on on the next engine at a limit,
//! an empty balance or when an engine is unavailable, starts on the first engine again once
//! its limit has reset, and a run missed while the computer slept runs once.

use std::fs;
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, HandoffReason, NewSchedule, PermissionMode, ProviderInput, ProviderKind,
    ResponseData, RunTarget, Schedule, ScheduleKind, SessionInfo, SwitchCause, TaskMode,
    TaskOutcome,
};
use henia_provider::mock::{MockServer, Reply};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    seen: Vec<(String, Event)>,
    project: TempDir,
    data: TempDir,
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

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

/// A rate limit that resets in `hours`.
fn limit(hours: u64) -> Reply {
    let reset = now() + hours * 3_600_000;
    Reply::StatusWithHeaders(
        429,
        r#"{"error":"usage limit reached"}"#.into(),
        vec![("x-ratelimit-reset-requests".into(), reset.to_string())],
    )
}

impl Bench {
    async fn new() -> Self {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        fs::write(project.path().join("notes.txt"), "alpha\n").unwrap();
        Self::open(data, project)
    }

    fn open(data: TempDir, project: TempDir) -> Self {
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
            data,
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

    async fn task(&self, new: NewSchedule) -> Schedule {
        match ok(&self.app, Command::CreateSchedule { schedule: new }).await {
            ResponseData::Schedule { schedule } => schedule,
            _ => unreachable!(),
        }
    }

    async fn tasks(&self) -> Vec<Schedule> {
        match ok(&self.app, Command::ListSchedules { session_id: None }).await {
            ResponseData::Schedules { schedules } => schedules,
            _ => unreachable!(),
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

    async fn handoff(&mut self) -> henia_protocol::Handoff {
        match self
            .until(|_, e| matches!(e, Event::EngineHandoff { .. }))
            .await
            .1
        {
            Event::EngineHandoff { handoff } => handoff,
            _ => unreachable!(),
        }
    }

    /// The tray notice of the run that just ended.
    async fn notice(&mut self) -> henia_protocol::TaskNotice {
        match self
            .until(|id, e| id.is_empty() && matches!(e, Event::TaskNotice { .. }))
            .await
            .1
        {
            Event::TaskNotice { notice } => notice,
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

    fn fired(&self) -> usize {
        self.seen
            .iter()
            .filter(|(_, e)| matches!(e, Event::ScheduleFired { .. }))
            .count()
    }
}

/// A task that runs at once in `session` on `chain`.
fn at_once(session: &str, chain: Vec<RunTarget>) -> NewSchedule {
    NewSchedule {
        session_id: session.into(),
        prompt: "Write the daily report".into(),
        name: Some("Daily report".into()),
        at: Some(now()),
        kind: Some(ScheduleKind::Once),
        chain,
        ..Default::default()
    }
}

async fn two_providers() -> (Bench, MockServer) {
    let mock = MockServer::start(vec![]).await;
    let b = Bench::new().await;
    for id in ["p1", "p2", "p3"] {
        b.provider(id, &mock.url).await;
    }
    (b, mock)
}

/// One run on a chain whose first engine fails with `reply`: the run goes on on the second
/// engine, says why, and its history keeps the switch.
async fn falls_back(reply: Reply, cause: SwitchCause) {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", reply);
    mock.push_for("m2", Reply::text("Report written."));
    let session = b.session(henia("p1", "m1")).await;
    let task = b
        .task(at_once(
            &session,
            vec![henia("p1", "m1"), henia("p2", "m2")],
        ))
        .await;

    let handoff = b.handoff().await;
    assert_eq!(handoff.reason, HandoffReason::Chain);
    assert_eq!(handoff.cause, Some(cause));
    assert_eq!(
        (handoff.from_engine.as_str(), handoff.to_engine.as_str()),
        ("provider:p1", "provider:p2")
    );
    let notice = b.notice().await;
    assert_eq!(
        (notice.outcome, notice.name.as_str(), notice.text.as_str()),
        (TaskOutcome::Finished, "Daily report", "Report written.")
    );
    let stored = b
        .tasks()
        .await
        .into_iter()
        .find(|t| t.id == task.id)
        .unwrap();
    let run = stored.history.last().unwrap();
    assert_eq!(run.outcome, TaskOutcome::Finished);
    assert_eq!((run.engine_label.as_str(), run.switches.len()), ("m2", 1));
    assert_eq!(run.switches[0].cause, cause);
    assert!(stored.done, "a one-off task ran");
    assert_eq!(b.info(&session).await.provider_id.as_deref(), Some("p2"));
}

#[tokio::test]
async fn a_limit_moves_the_run_to_the_next_engine() {
    falls_back(limit(2), SwitchCause::Limit).await;
}

#[tokio::test]
async fn an_empty_balance_moves_the_run_to_the_next_engine() {
    falls_back(
        Reply::Status(402, r#"{"error":"insufficient credits"}"#.into()),
        SwitchCause::Balance,
    )
    .await;
}

#[tokio::test]
async fn an_unavailable_engine_moves_the_run_to_the_next_one() {
    falls_back(
        Reply::Status(401, r#"{"error":"invalid key"}"#.into()),
        SwitchCause::Unavailable,
    )
    .await;
}

#[tokio::test]
async fn a_server_that_is_down_moves_the_run_on() {
    let mock = MockServer::start(vec![]).await;
    let mut b = Bench::new().await;
    // Nothing listens on this port.
    b.provider("down", "http://127.0.0.1:9").await;
    b.provider("p2", &mock.url).await;
    mock.push_for("m2", Reply::text("Done elsewhere."));
    let session = b.session(henia("down", "m1")).await;
    b.task(at_once(
        &session,
        vec![henia("down", "m1"), henia("p2", "m2")],
    ))
    .await;
    let handoff = b.handoff().await;
    assert_eq!(handoff.cause, Some(SwitchCause::Unavailable));
    assert_eq!(handoff.to_engine, "provider:p2");
    assert_eq!(b.notice().await.outcome, TaskOutcome::Finished);
}

#[tokio::test]
async fn a_bad_request_is_an_error_not_a_reason_to_switch() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", Reply::Status(400, r#"{"error":"bad prompt"}"#.into()));
    let session = b.session(henia("p1", "m1")).await;
    b.task(at_once(
        &session,
        vec![henia("p1", "m1"), henia("p2", "m2")],
    ))
    .await;
    let notice = b.notice().await;
    assert_eq!(notice.outcome, TaskOutcome::Error);
    assert!(!b
        .seen
        .iter()
        .any(|(_, e)| matches!(e, Event::EngineHandoff { .. })));
    assert_eq!(b.info(&session).await.provider_id.as_deref(), Some("p1"));
}

#[tokio::test]
async fn every_engine_of_the_chain_is_tried_in_order() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", limit(2));
    mock.push_for("m2", Reply::Status(402, "{}".into()));
    mock.push_for("m3", Reply::text("Third did it."));
    let session = b.session(henia("p1", "m1")).await;
    let chain = vec![henia("p1", "m1"), henia("p2", "m2"), henia("p3", "m3")];
    b.task(at_once(&session, chain)).await;
    let first = b.handoff().await;
    let second = b.handoff().await;
    assert_eq!(
        (first.to_engine.as_str(), first.cause),
        ("provider:p2", Some(SwitchCause::Limit))
    );
    assert_eq!(
        (second.to_engine.as_str(), second.cause),
        ("provider:p3", Some(SwitchCause::Balance))
    );
    assert_eq!(b.notice().await.text, "Third did it.");
}

#[tokio::test]
async fn the_next_run_returns_to_the_first_engine_once_its_limit_resets() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", limit(2));
    mock.push_for("m2", Reply::text("Run one on the second engine."));
    mock.push_for("m2", Reply::text("Run two, still on the second."));
    mock.push_for("m1", Reply::text("Run three, back on the first."));
    let session = b.session(henia("p1", "m1")).await;
    let task = b
        .task(NewSchedule {
            kind: Some(ScheduleKind::Every { minutes: 60 }),
            ..at_once(&session, vec![henia("p1", "m1"), henia("p2", "m2")])
        })
        .await;
    assert_eq!(b.handoff().await.to_engine, "provider:p2");
    b.notice().await;

    // An hour later the first engine is still limited: the run starts on the second.
    b.app.clock().advance(Duration::from_secs(61 * 60));
    assert_eq!(b.notice().await.text, "Run two, still on the second.");
    assert_eq!(b.info(&session).await.provider_id.as_deref(), Some("p2"));

    // Past the reset: the run starts on the first engine again, with a line saying so.
    b.app.clock().advance(Duration::from_secs(2 * 3600));
    let back = b.handoff().await;
    assert_eq!(
        (back.reason, back.cause, back.to_engine.as_str()),
        (
            HandoffReason::Return,
            Some(SwitchCause::Return),
            "provider:p1"
        )
    );
    assert_eq!(b.notice().await.text, "Run three, back on the first.");
    let stored = b
        .tasks()
        .await
        .into_iter()
        .find(|t| t.id == task.id)
        .unwrap();
    assert_eq!(stored.runs, 3);
    let last = stored.history.last().unwrap();
    assert_eq!(last.switches[0].cause, SwitchCause::Return);
    assert_eq!(last.engine_label, "m1");
}

#[tokio::test]
async fn a_run_missed_while_asleep_runs_once() {
    let (mut b, mock) = two_providers().await;
    for _ in 0..3 {
        mock.push_for("m1", Reply::text("Checked."));
    }
    let session = b.session(henia("p1", "m1")).await;
    let task = b
        .task(NewSchedule {
            session_id: session.clone(),
            prompt: "Check the inbox".into(),
            kind: Some(ScheduleKind::Every { minutes: 60 }),
            ..Default::default()
        })
        .await;
    // Five hours pass at once, as when the computer wakes up.
    b.app.clock().advance(Duration::from_secs(5 * 3600 + 120));
    b.notice().await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    while let Ok(event) = b.events.try_recv() {
        b.seen.push(event);
    }
    assert_eq!(b.fired(), 1, "five missed slots, one run");
    let stored = b
        .tasks()
        .await
        .into_iter()
        .find(|t| t.id == task.id)
        .unwrap();
    let now = b.app.clock().now_ms();
    assert!(stored.next_run > now && stored.next_run - now <= 3_600_000);
    assert_eq!(stored.runs, 1);
}

#[test]
fn a_run_missed_while_henia_was_closed_runs_once_after_it_starts() {
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap()
    };
    // The provider lives on through both starts of Henia.
    let server = runtime();
    let mock = server.block_on(MockServer::start(vec![]));
    for _ in 0..3 {
        mock.push_for("m1", Reply::text("Caught up."));
    }

    // Henia runs, a cron task is set up for later, and Henia closes.
    let first = runtime();
    let (data, project, task) = first.block_on(async {
        let b = Bench::new().await;
        b.provider("p1", &mock.url).await;
        let session = b.session(henia("p1", "m1")).await;
        let task = b
            .task(NewSchedule {
                session_id: session,
                prompt: "Morning summary".into(),
                kind: Some(ScheduleKind::Cron {
                    expr: "0 * * * *".into(),
                }),
                ..Default::default()
            })
            .await;
        (b.data, b.project, task)
    });
    first.shutdown_background();

    // The computer was off for three hours: the run was due long ago.
    let store = henia_core::store::Store::open(&data.path().join("henia.db")).unwrap();
    let mut stored: Vec<serde_json::Value> = store.json_setting("schedules").unwrap().unwrap();
    stored[0]["next_run"] = (now() - 3 * 3_600_000).into();
    store.set_json_setting("schedules", &stored).unwrap();
    drop(store);

    let second = runtime();
    second.block_on(async {
        let mut b = Bench::open(data, project);
        assert_eq!(b.notice().await.text, "Caught up.");
        tokio::time::sleep(Duration::from_millis(500)).await;
        while let Ok(event) = b.events.try_recv() {
            b.seen.push(event);
        }
        let stored = b
            .tasks()
            .await
            .into_iter()
            .find(|t| t.id == task.id)
            .unwrap();
        assert!(stored.next_run > now());
        // Three missed slots, one run. (Its start may come before this client listens.)
        assert_eq!((stored.runs, stored.history.len()), (1, 1));
    });
    second.shutdown_background();
    server.shutdown_background();
}

#[tokio::test]
async fn a_new_session_per_run_goes_to_a_group_named_after_the_task() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", Reply::text("Fresh run."));
    let origin = b.session(henia("p1", "m1")).await;
    let task = b
        .task(NewSchedule {
            mode: Some(TaskMode::NewSession),
            ..at_once(&origin, vec![henia("p1", "m1")])
        })
        .await;
    let notice = b.notice().await;
    assert_ne!(notice.session_id, origin);
    let info = b.info(&notice.session_id).await;
    assert!(info.title.starts_with("Daily report, "), "{}", info.title);
    assert_eq!(info.task_id.as_deref(), Some(task.id.as_str()));
    // Unattended: the mode of the session it was made from, not Ask.
    assert_eq!(info.permission_mode, PermissionMode::FullAccess);
    let ResponseData::ProjectGroups { groups } = ok(&b.app, Command::ListProjectGroups).await
    else {
        panic!()
    };
    let group = groups.iter().find(|g| g.name == "Daily report").unwrap();
    assert_eq!(info.group_id.as_deref(), Some(group.id.as_str()));
}

#[tokio::test]
async fn pause_resume_and_run_now() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", Reply::text("Now."));
    let session = b.session(henia("p1", "m1")).await;
    let task = b
        .task(NewSchedule {
            session_id: session.clone(),
            prompt: "Tidy up".into(),
            kind: Some(ScheduleKind::Every { minutes: 120 }),
            ..Default::default()
        })
        .await;
    ok(
        &b.app,
        Command::SetSchedulePaused {
            schedule_id: task.id.clone(),
            paused: true,
        },
    )
    .await;
    b.app.clock().advance(Duration::from_secs(3 * 3600));
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(b.tasks().await[0].runs, 0, "paused");
    ok(
        &b.app,
        Command::RunScheduleNow {
            schedule_id: task.id.clone(),
        },
    )
    .await;
    assert_eq!(b.notice().await.text, "Now.");
    let stored = &b.tasks().await[0];
    assert_eq!((stored.runs, stored.paused), (1, true));
}

#[tokio::test]
async fn the_users_title_stays() {
    let (mut b, mock) = two_providers().await;
    mock.push_for("m1", Reply::text("Hi."));
    let session = b.session(henia("p1", "m1")).await;
    ok(
        &b.app,
        Command::RenameSession {
            session_id: session.clone(),
            title: "  My research  ".into(),
        },
    )
    .await;
    assert!(b
        .app
        .handle(Command::RenameSession {
            session_id: session.clone(),
            title: " ".into(),
        })
        .await
        .is_err());
    ok(
        &b.app,
        Command::SendMessage {
            session_id: session.clone(),
            text: "first message makes no title now".into(),
            delivery: None,
        },
    )
    .await;
    b.until(|id, e| id == session && matches!(e, Event::TurnFinished { .. }))
        .await;
    let info = b.info(&session).await;
    assert_eq!(
        (info.title.as_str(), info.title_by_user),
        ("My research", true)
    );
}
