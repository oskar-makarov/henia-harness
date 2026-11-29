//! The quality tools in the agent loop, against a scripted provider: the done gate (green,
//! red then fixed, the attempt limit, off), the shared board (claims, the warning on an
//! edit, expiry), and with a real Chrome or Edge the app's log (errors, a failed fetch, a
//! slow one, no cookies) and a visual baseline, compare and accept. One browser test, so
//! only one browser runs at a time.

use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::http::header;
use axum::response::{Html, IntoResponse};
use axum::routing::get;
use axum::Router;
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    AppLogKind, AppLogLevel, BoardPostKind, Command, Event, GateCheckKind, GateRun,
    PermissionDecision, PermissionMode, ProviderInput, ProviderKind, QualitySettings, ResponseData,
    RunTarget, ToolResult, TurnEnd, VisualMode, VisualState,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    mock: MockServer,
    project: TempDir,
    data: TempDir,
}

impl Bench {
    async fn new(replies: Vec<Reply>, files: &[(&str, &str)]) -> Self {
        // An empty folder of the build's own, reused: one kept in a static would never be
        // removed from the temp folder.
        let home = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("quality-home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HENIA_IMPORT_HOME", &home);
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = project.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let app = App::open(&DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        })
        .unwrap();
        let events = app.subscribe();
        ok(
            &app,
            Command::SaveProvider {
                provider: ProviderInput {
                    id: Some("main".into()),
                    name: "main".into(),
                    kind: ProviderKind::OpenaiCompatible,
                    base_url: mock.url.clone(),
                    api_key: None,
                    role: Default::default(),
                },
            },
        )
        .await;
        Self {
            app,
            events,
            mock,
            project,
            data,
        }
    }

    fn path(&self) -> String {
        self.project.path().to_string_lossy().into_owned()
    }

    async fn session(&self, mode: PermissionMode) -> String {
        let ResponseData::Session { session } = ok(
            &self.app,
            Command::CreateSession {
                group_id: None,
                project_path: self.path(),
                agent_id: None,
                parent_id: None,
                target: Some(RunTarget::Henia {
                    provider_id: "main".into(),
                    model: "m".into(),
                }),
            },
        )
        .await
        else {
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

    /// Events of a session until its turn ends; permission questions are allowed.
    async fn turn(&mut self, session: &str) -> (Vec<Event>, TurnEnd) {
        let mut seen = Vec::new();
        loop {
            let (sid, event) = tokio::time::timeout(Duration::from_secs(120), self.events.recv())
                .await
                .expect("timed out")
                .unwrap();
            if sid != session {
                continue;
            }
            if let Event::PermissionRequested { request } = &event {
                ok(
                    &self.app,
                    Command::ResolvePermission {
                        session_id: session.into(),
                        request_id: request.request_id.clone(),
                        decision: PermissionDecision::AllowAlways { prefix: None },
                    },
                )
                .await;
            }
            if let Event::TurnFinished { reason, .. } = &event {
                let reason = *reason;
                seen.push(event);
                return (seen, reason);
            }
            seen.push(event);
        }
    }

    async fn quality(&self, settings: QualitySettings) {
        ok(
            &self.app,
            Command::SaveQuality {
                project_path: self.path(),
                settings,
            },
        )
        .await;
    }

    /// Trusts `.henia/verify.json` as it is now.
    async fn trust_verify(&self) {
        let ResponseData::Quality { quality } = ok(
            &self.app,
            Command::GetQuality {
                project_path: self.path(),
            },
        )
        .await
        else {
            panic!()
        };
        ok(
            &self.app,
            Command::TrustVerifyFile {
                project_path: self.path(),
                trusted: true,
                hash: quality.file_hash,
            },
        )
        .await;
    }
}

fn gates(events: &[Event]) -> Vec<GateRun> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::GateRan { gate } => Some(gate.clone()),
            _ => None,
        })
        .collect()
}

/// A check that passes once `ok.txt` exists, and says why it fails otherwise.
fn verify_file() -> String {
    let check = if cfg!(windows) {
        "if (Test-Path ok.txt) { Write-Host 'all good'; exit 0 } else { Write-Host 'check failed: ok.txt is missing'; exit 1 }"
    } else {
        "if [ -f ok.txt ]; then echo 'all good'; else echo 'check failed: ok.txt is missing'; exit 1; fi"
    };
    json!({ "commands": [{ "name": "unit", "command": check }] }).to_string()
}

fn write(id: &str, path: &str) -> Reply {
    call(id, "write_file", json!({ "path": path, "content": "x\n" }))
}

#[tokio::test]
async fn the_gate_sends_red_back_until_it_is_fixed() {
    let replies = vec![
        write("c1", "src/a.txt"),
        Reply::text("Done."),
        // Back with the failure: the agent fixes it.
        write("c2", "ok.txt"),
        Reply::text("Fixed and done."),
    ];
    let verify = verify_file();
    let mut b = Bench::new(replies, &[(".henia/verify.json", &verify)]).await;
    b.trust_verify().await;
    let s = b.session(PermissionMode::FullAccess).await;
    b.send(&s, "Change a.").await;
    let (events, end) = b.turn(&s).await;
    assert_eq!(end, TurnEnd::Finished);
    let runs = gates(&events);
    assert_eq!(runs.len(), 2, "{runs:#?}");
    assert!(!runs[0].passed && !runs[0].gave_up);
    assert_eq!((runs[0].attempt, runs[0].max_attempts), (1, 2));
    assert_eq!(runs[0].checks[0].kind, GateCheckKind::Command);
    assert!(runs[0].checks[0]
        .output
        .as_deref()
        .unwrap()
        .contains("check failed"));
    assert_eq!(runs[0].changed, ["src/a.txt"]);
    assert!(runs[1].passed && runs[1].attempt == 2);
    // The failure went back to the agent as a message, and the turn went on.
    let requests = b.mock.requests();
    assert_eq!(requests.len(), 4);
    let messages = requests[2].body["messages"].as_array().unwrap();
    let last = messages.last().unwrap()["content"].as_str().unwrap();
    assert!(
        last.contains("checks before finishing failed (attempt 1 of 2)"),
        "{last}"
    );
    assert!(last.contains("check failed: ok.txt is missing"), "{last}");
    // The requests the gate sent the agent back for are counted apart.
    let ResponseData::Usage { report } = ok(
        &b.app,
        Command::GetUsage {
            session_id: Some(s.clone()),
        },
    )
    .await
    else {
        panic!("expected usage")
    };
    let requests = |purpose: &str| {
        report
            .by_purpose
            .iter()
            .find(|g| g.key == purpose)
            .map_or(0, |g| g.totals.requests)
    };
    assert_eq!((requests("chat"), requests("done gate")), (2, 2));
}

#[tokio::test]
async fn the_gate_is_green_at_once_and_quiet_without_changes() {
    let replies = vec![
        write("c1", "src/a.txt"),
        Reply::text("Done."),
        Reply::text("Nothing to change."),
    ];
    let verify = verify_file();
    let mut b = Bench::new(replies, &[(".henia/verify.json", &verify), ("ok.txt", "")]).await;
    b.trust_verify().await;
    let s = b.session(PermissionMode::FullAccess).await;
    b.send(&s, "Change a.").await;
    let (events, _) = b.turn(&s).await;
    let runs = gates(&events);
    assert_eq!(runs.len(), 1);
    assert!(runs[0].passed);
    assert_eq!(runs[0].checks.len(), 1);
    assert_eq!(b.mock.requests().len(), 2, "green: the turn ends");
    // A turn that changes nothing runs no checks.
    b.send(&s, "Just answer.").await;
    let (events, _) = b.turn(&s).await;
    assert!(gates(&events).is_empty());
}

#[tokio::test]
async fn the_gate_gives_up_at_its_attempt_limit_and_can_be_off() {
    let replies = vec![
        write("c1", "src/a.txt"),
        Reply::text("Done."),
        Reply::text("Still done."),
        // The second turn, with the gate off.
        write("c2", "src/b.txt"),
        Reply::text("Done again."),
    ];
    let verify = verify_file();
    let mut b = Bench::new(replies, &[(".henia/verify.json", &verify)]).await;
    b.trust_verify().await;
    let s = b.session(PermissionMode::FullAccess).await;
    b.send(&s, "Change a.").await;
    let (events, end) = b.turn(&s).await;
    assert_eq!(end, TurnEnd::Error);
    let runs = gates(&events);
    assert_eq!(runs.len(), 2);
    assert!(!runs[1].passed && runs[1].gave_up, "{runs:#?}");
    assert_eq!(
        b.mock.requests().len(),
        3,
        "two attempts, then the turn ends"
    );

    b.quality(QualitySettings {
        gate: false,
        ..Default::default()
    })
    .await;
    b.send(&s, "Change b.").await;
    let (events, _) = b.turn(&s).await;
    assert!(gates(&events).is_empty(), "off");
    assert_eq!(b.mock.requests().len(), 5);
    // An untrusted file never runs: the trust goes when the file changes.
    fs::write(
        b.project.path().join(".henia/verify.json"),
        json!({ "commands": [{ "command": "exit 1" }] }).to_string(),
    )
    .unwrap();
    let ResponseData::Quality { quality } = ok(
        &b.app,
        Command::GetQuality {
            project_path: b.path(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(!quality.trusted);
    let _ = &b.data;
}

#[tokio::test]
async fn the_board_warns_on_claimed_files_and_claims_end_with_the_turn() {
    // One provider for both sessions: A claims and waits, B edits the claimed file and
    // lets A go on. The last replies are the same, whoever takes them.
    let replies = vec![
        call(
            "a1",
            "board_claim",
            json!({ "paths": ["src/shared"], "note": "moving the parser" }),
        ),
        call(
            "a2",
            "wait_for",
            json!({ "conditions": [{ "kind": "file", "path": "go.txt", "change": "appears" }], "timeout_seconds": 60 }),
        ),
        call(
            "b1",
            "board_claim",
            json!({ "paths": ["src/shared/parse.ts"] }),
        ),
        write("b2", "src/shared/parse.ts"),
        call(
            "b3",
            "board_post",
            json!({ "kind": "handover", "text": "Left parse.ts as it was, over to you.", "paths": ["src/shared/parse.ts"] }),
        ),
        write("b4", "go.txt"),
        Reply::text("Done."),
        Reply::text("Done."),
    ];
    let mut b = Bench::new(replies, &[]).await;
    b.quality(QualitySettings {
        gate: false,
        ..Default::default()
    })
    .await;
    let a = b.session(PermissionMode::FullAccess).await;
    let other = b.session(PermissionMode::FullAccess).await;
    b.send(&a, "Move the parser.").await;
    // A claims and starts waiting.
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), b.events.recv())
            .await
            .unwrap()
            .unwrap();
        if sid == a && matches!(event, Event::WaitUpdated { .. }) {
            break;
        }
    }
    let ResponseData::Board { board } = ok(
        &b.app,
        Command::GetBoard {
            project_path: b.path(),
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(board.claims.len(), 1);
    assert_eq!(board.claims[0].paths, ["src/shared"]);

    b.send(&other, "Fix parse.ts.").await;
    let mut results = Vec::new();
    let mut a_done = false;
    let mut b_done = false;
    while !(a_done && b_done) {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), b.events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::ToolCallFinished { result, .. } if sid == other => results.push(result),
            Event::TurnFinished { .. } if sid == a => a_done = true,
            Event::TurnFinished { .. } if sid == other => b_done = true,
            _ => {}
        }
    }
    let text = |r: &ToolResult| match r {
        ToolResult::Text { text } | ToolResult::File { text, .. } => text.clone(),
        ToolResult::Diff { diff, .. } => diff.clone(),
        other => format!("{other:?}"),
    };
    // Claiming what another session holds tells who has it.
    assert!(
        text(&results[0]).contains("moving the parser"),
        "{}",
        text(&results[0])
    );
    // The edit went through, with the warning in its result.
    let edit = text(&results[1]);
    assert!(
        edit.contains("[Board: src/shared/parse.ts is claimed by the session"),
        "{edit}"
    );
    assert!(b.project.path().join("src/shared/parse.ts").exists());

    // Both turns ended: no claims are left, the post stays.
    let ResponseData::Board { board } = ok(
        &b.app,
        Command::GetBoard {
            project_path: b.path(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(board.claims.is_empty(), "{:?}", board.claims);
    assert_eq!(board.posts.len(), 1);
    assert_eq!(board.posts[0].kind, BoardPostKind::Handover);
    assert_eq!(board.posts[0].paths, ["src/shared/parse.ts"]);
}

#[tokio::test]
async fn the_user_releases_a_claim() {
    let replies = vec![
        call("a1", "board_claim", json!({ "paths": ["docs"] })),
        call(
            "a2",
            "wait_for",
            json!({ "conditions": [{ "kind": "file", "path": "go.txt", "change": "appears" }], "timeout_seconds": 60 }),
        ),
        Reply::text("Done."),
    ];
    let mut b = Bench::new(replies, &[]).await;
    let a = b.session(PermissionMode::FullAccess).await;
    b.send(&a, "Docs.").await;
    loop {
        let (sid, event) = b.events.recv().await.unwrap();
        if sid == a && matches!(event, Event::WaitUpdated { .. }) {
            break;
        }
    }
    let ResponseData::Board { board } = ok(
        &b.app,
        Command::GetBoard {
            project_path: b.path(),
        },
    )
    .await
    else {
        panic!()
    };
    let ResponseData::Board { board } = ok(
        &b.app,
        Command::ReleaseBoardClaim {
            project_path: b.path(),
            claim_id: board.claims[0].id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(board.claims.is_empty());
    assert_eq!(board.posts[0].kind, BoardPostKind::System);
    fs::write(b.project.path().join("go.txt"), "").unwrap();
    let (_, end) = b.turn(&a).await;
    assert_eq!(end, TurnEnd::Finished);
}

// ---------------------------------------------------------------------------------------
// With a browser

const PAGE: &str = r##"<!doctype html><html><head><title>Logs</title><style>
  body { margin: 0; font: 16px Arial, sans-serif; background: #fff; color: #111; }
  h1 { margin: 24px; font-size: 24px; }
  .badge { display: inline-block; margin: 0 24px; padding: 4px 10px; border-radius: 10px; background: #e33; color: #fff; }
</style></head><body>
<h1 id="title">Orders</h1>
<p><a href="/other">Other</a></p>
<script>
  console.log('fine');
  console.warn('deprecated call');
  console.error('Failed to render', 42);
  setTimeout(() => { null.boom(); }, 0);
  fetch('/missing').catch(() => {});
  fetch('/slow').catch(() => {});
  fetch(location.origin.replace('127.0.0.1', 'localhost') + '/cors').catch(() => {});
</script>
</body></html>"##;

fn page(flipped: bool) -> String {
    if flipped {
        PAGE.replace(
            "<h1 id=\"title\">Orders</h1>",
            "<h1 id=\"title\">Orders</h1><span class=\"badge\" id=\"new\">New</span>",
        )
    } else {
        PAGE.to_string()
    }
}

#[tokio::test]
async fn app_logs_and_visual_checks_with_a_browser() {
    if std::env::var_os("CI").is_some() {
        eprintln!("skipped: CI has no Chrome or Edge to drive");
        return;
    }
    let probe = tempfile::tempdir().unwrap();
    if henia_core::browser::find(probe.path()).is_none() {
        eprintln!("skipped: neither Chrome nor Edge is installed here");
        return;
    }
    let flipped = Arc::new(AtomicBool::new(false));
    let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", site.local_addr().unwrap());
    let router = Router::new()
        .route(
            "/",
            get({
                let flipped = flipped.clone();
                move || {
                    let flipped = flipped.clone();
                    async move { Html(page(flipped.load(Ordering::SeqCst))) }
                }
            }),
        )
        .route(
            "/flip",
            get({
                let flipped = flipped.clone();
                move || {
                    let flipped = flipped.clone();
                    async move {
                        flipped.store(true, Ordering::SeqCst);
                        Html("<title>Flipped</title>")
                    }
                }
            }),
        )
        .route(
            "/missing",
            get(|| async {
                (
                    axum::http::StatusCode::NOT_FOUND,
                    [
                        (header::SET_COOKIE, "sid=s3cret-cookie"),
                        (header::CONTENT_TYPE, "text/plain"),
                    ],
                    "nope",
                )
                    .into_response()
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(2300)).await;
                "late"
            }),
        )
        .route("/cors", get(|| async { "no cors headers here" }));
    tokio::spawn(async move { axum::serve(site, router).await });

    let replies = vec![
        call("e1", "app_open", json!({ "url": format!("{base}/") })),
        call(
            "e2",
            "wait_for",
            json!({ "conditions": [{ "kind": "file", "path": "never.txt", "change": "appears" }], "timeout_seconds": 4 }),
        ),
        call("e3", "app_logs", json!({})),
        call(
            "e4",
            "app_logs",
            json!({ "kind": "network", "level": "error" }),
        ),
        call(
            "e5",
            "visual_baseline",
            json!({ "screens": ["/"], "sizes": ["800x600"], "themes": ["light", "dark"] }),
        ),
        call("e6", "visual_compare", json!({})),
        call(
            "e7",
            "app_act",
            json!({ "action": "navigate", "url": format!("{base}/flip") }),
        ),
        call("e8", "visual_compare", json!({})),
        call("e9", "app_act", json!({ "action": "close" })),
        Reply::text("Done."),
    ];
    let mut b = Bench::new(replies, &[]).await;
    let s = b.session(PermissionMode::Ask).await;
    b.send(&s, "Look at the app.").await;
    let mut results = Vec::new();
    let mut badge = None;
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(120), b.events.recv())
            .await
            .expect("timed out")
            .unwrap();
        if sid != s {
            continue;
        }
        match event {
            Event::PermissionRequested { request } => {
                ok(
                    &b.app,
                    Command::ResolvePermission {
                        session_id: s.clone(),
                        request_id: request.request_id,
                        decision: PermissionDecision::AllowAlways { prefix: None },
                    },
                )
                .await;
            }
            Event::AppLogsUpdated { errors, .. } if results.len() < 3 => {
                badge = badge.max(Some(errors))
            }
            Event::ToolCallFinished {
                result, is_error, ..
            } => results.push((result, is_error)),
            Event::TurnFinished { .. } => break,
            _ => {}
        }
    }
    assert_eq!(results.len(), 9, "{results:#?}");
    assert!(
        badge.is_some_and(|e| e > 0),
        "the badge was told about errors"
    );

    // Everything the page logged.
    let ToolResult::AppLogs { entries, .. } = &results[2].0 else {
        panic!("{:?}", results[2])
    };
    let has = |kind: AppLogKind, level: AppLogLevel, part: &str| {
        entries
            .iter()
            .any(|e| e.kind == kind && e.level == level && e.text.contains(part))
    };
    assert!(
        has(
            AppLogKind::Console,
            AppLogLevel::Error,
            "Failed to render 42"
        ),
        "{entries:#?}"
    );
    assert!(has(
        AppLogKind::Console,
        AppLogLevel::Warning,
        "deprecated call"
    ));
    assert!(
        !entries.iter().any(|e| e.text.contains("fine")),
        "plain logs are left out"
    );
    assert!(has(AppLogKind::Exception, AppLogLevel::Error, "TypeError"));
    let exception = entries
        .iter()
        .find(|e| e.kind == AppLogKind::Exception)
        .unwrap();
    assert!(
        exception
            .source
            .as_deref()
            .is_some_and(|s| s.starts_with(&base)),
        "{exception:?}"
    );
    let missing = entries
        .iter()
        .find(|e| e.url.as_deref() == Some(&format!("{base}/missing")))
        .expect("the failed fetch");
    assert_eq!(missing.status, Some(404));
    assert!(missing.headers.iter().any(|h| h.name == "content-type"));
    assert!(!missing.headers.iter().any(|h| h.name.contains("cookie")));
    let all = serde_json::to_string(entries).unwrap();
    assert!(!all.contains("s3cret-cookie"), "no cookie anywhere");
    assert!(entries
        .iter()
        .any(|e| e.slow && e.url.as_deref().is_some_and(|u| u.ends_with("/slow"))));
    assert!(
        entries.iter().any(|e| e.text.starts_with("CORS")),
        "{entries:#?}"
    );
    // The network filter.
    let ToolResult::AppLogs { entries: net, .. } = &results[3].0 else {
        panic!()
    };
    assert!(!net.is_empty());
    assert!(net
        .iter()
        .all(|e| e.kind == AppLogKind::Network && e.level == AppLogLevel::Error));

    // Baseline, the same, then a change found where it is.
    let ToolResult::Visual { mode, screens, .. } = &results[4].0 else {
        panic!("{:?}", results[4])
    };
    assert_eq!(*mode, VisualMode::Baseline);
    assert_eq!(screens.len(), 2);
    assert!(screens.iter().all(|s| s.state == VisualState::New));
    let ToolResult::Visual { screens, .. } = &results[5].0 else {
        panic!("{:?}", results[5])
    };
    assert!(
        screens.iter().all(|s| s.state == VisualState::Same),
        "{screens:#?}"
    );
    let ToolResult::Visual {
        screens, run_id, ..
    } = &results[7].0
    else {
        panic!("{:?}", results[7])
    };
    assert!(
        screens.iter().all(|s| s.state == VisualState::Changed),
        "{screens:#?}"
    );
    let region = &screens[0].regions[0];
    assert!(
        region.elements.iter().any(|e| e.contains("#new")),
        "{region:?}"
    );
    assert!(screens[0]
        .diff_path
        .as_deref()
        .is_some_and(|p| std::path::Path::new(p).is_file()));

    // The user accepts one screen: it is the baseline now.
    let ResponseData::VisualAccepted { keys } = ok(
        &b.app,
        Command::AcceptVisual {
            project_path: b.path(),
            run_id: run_id.clone(),
            keys: vec![screens[0].key.clone()],
        },
    )
    .await
    else {
        panic!()
    };
    assert_eq!(keys, [screens[0].key.clone()]);
    assert!(!results[8].1, "closed");
    let profile = format!(
        "--user-data-dir={}",
        b.data.path().join("app-profile").display()
    );
    b.app.close().await;
    assert_eq!(running_with(&profile), 0, "nothing is left running");
}

/// Processes whose command line holds `arg`, from the system's list.
fn running_with(arg: &str) -> usize {
    let mut system = sysinfo::System::new().expect("the list of processes");
    system.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::All,
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always),
    );
    system
        .processes()
        .values()
        .filter(|p| p.cmd().iter().any(|a| a.to_str() == Some(arg)))
        .count()
}
