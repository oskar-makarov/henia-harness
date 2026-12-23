//! The evidence of a turn that changed files, from the outside: for Henia's own engine
//! against a scripted provider and for an external agent over ACP. What Henia saw counts,
//! what the agent says does not.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, CustomAgent, Event, EvidenceGapKind, EvidenceKind, EvidenceOutcome, EvidenceResult,
    EvidenceSource, PermissionDecision, PermissionMode, ProviderInput, ProviderKind,
    QualitySettings, ResponseData, RunTarget, SecretInput, SecretScope, TaskEvidence, ToolResult,
    TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tempfile::TempDir;
use tokio::sync::broadcast::Receiver;

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn open(data: &Path) -> Arc<App> {
    App::open(&DataDir {
        path: data.to_path_buf(),
        portable: true,
    })
    .unwrap()
}

fn git(root: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// A test runner of the project: green while `ok.txt` is there.
const RUNNER: &str = if cfg!(windows) {
    ".\\pytest.cmd"
} else {
    "./pytest"
};

struct Bench {
    app: Arc<App>,
    events: Receiver<(String, Event)>,
    _mock: MockServer,
    project: TempDir,
    data: TempDir,
    session: String,
    /// Answer to questions about commands.
    allow: bool,
}

impl Bench {
    async fn new(replies: Vec<Reply>, agent: bool) -> Self {
        let home = Path::new(env!("CARGO_TARGET_TMPDIR")).join("evidence-home");
        fs::create_dir_all(&home).unwrap();
        std::env::set_var("HENIA_IMPORT_HOME", &home);
        let mock = MockServer::start(replies).await;
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/a.txt"), "one\ntwo\n").unwrap();
        fs::write(root.join("ok.txt"), "").unwrap();
        fs::write(
            root.join("pytest.cmd"),
            "@if exist ok.txt (echo green& exit /b 0) else (echo red& exit /b 1)\r\n",
        )
        .unwrap();
        fs::write(
            root.join("pytest"),
            "#!/bin/sh\n[ -f ok.txt ] || { echo red; exit 1; }\necho green\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root.join("pytest"), fs::Permissions::from_mode(0o755)).unwrap();
        }
        git(root, &["init", "-q", "-b", "main"]);
        git(root, &["config", "user.email", "t@t"]);
        git(root, &["config", "user.name", "t"]);
        git(root, &["config", "core.autocrlf", "false"]);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "start"]);
        let app = open(data.path());
        let events = app.subscribe();
        ok(
            &app,
            Command::SaveProvider {
                provider: ProviderInput {
                    id: Some("main".into()),
                    name: "Test provider".into(),
                    kind: ProviderKind::OpenaiCompatible,
                    base_url: mock.url.clone(),
                    api_key: None,
                    role: Default::default(),
                },
            },
        )
        .await;
        if agent {
            let agent = CustomAgent {
                id: "mock".into(),
                name: "Mock agent".into(),
                command: PathBuf::from(env!("CARGO_BIN_EXE_mock_acp"))
                    .display()
                    .to_string(),
                args: Vec::new(),
            };
            ok(&app, Command::SaveCustomAgent { agent }).await;
        }
        let ResponseData::Session { session } = ok(
            &app,
            Command::CreateSession {
                group_id: None,
                project_path: root.to_string_lossy().into_owned(),
                agent_id: agent.then(|| "mock".into()),
                parent_id: None,
                target: (!agent).then(|| RunTarget::Henia {
                    provider_id: "main".into(),
                    model: "m".into(),
                }),
            },
        )
        .await
        else {
            panic!("expected a session")
        };
        let session = session.info.id;
        let bench = Self {
            app,
            events,
            _mock: mock,
            project,
            data,
            session,
            allow: true,
        };
        bench.mode(PermissionMode::FullAccess).await;
        bench
    }

    fn root(&self) -> &Path {
        self.project.path()
    }

    async fn mode(&self, mode: PermissionMode) {
        ok(
            &self.app,
            Command::SetPermissionMode {
                session_id: self.session.clone(),
                mode,
            },
        )
        .await;
    }

    /// The project's own check, trusted by the owner.
    async fn verify_file(&self) {
        let project_path = self.root().display().to_string();
        fs::create_dir_all(self.root().join(".henia")).unwrap();
        fs::write(
            self.root().join(".henia/verify.json"),
            json!({ "commands": [{ "command": RUNNER }] }).to_string(),
        )
        .unwrap();
        let get = Command::GetQuality {
            seen: None,
            project_path: project_path.clone(),
            session_id: None,
        };
        let ResponseData::Quality { quality, evidence } = ok(&self.app, get).await else {
            panic!()
        };
        assert!(evidence.is_none());
        ok(
            &self.app,
            Command::TrustVerifyFile {
                project_path,
                trusted: true,
                hash: quality.file_hash,
            },
        )
        .await;
    }

    async fn gate(&self, on: bool) {
        ok(
            &self.app,
            Command::SaveQuality {
                project_path: self.root().display().to_string(),
                settings: QualitySettings {
                    gate: on,
                    ..Default::default()
                },
            },
        )
        .await;
    }

    async fn turn(&mut self, text: &str) -> (TurnEnd, Option<TaskEvidence>) {
        ok(
            &self.app,
            Command::SendMessage {
                session_id: self.session.clone(),
                text: text.into(),
                delivery: None,
            },
        )
        .await;
        loop {
            let (session, event) =
                tokio::time::timeout(Duration::from_secs(90), self.events.recv())
                    .await
                    .expect("timed out")
                    .unwrap();
            if session != self.session {
                continue;
            }
            match event {
                Event::PermissionRequested { request } => {
                    let decision = if self.allow {
                        PermissionDecision::AllowOnce
                    } else {
                        PermissionDecision::Deny
                    };
                    ok(
                        &self.app,
                        Command::ResolvePermission {
                            session_id: self.session.clone(),
                            request_id: request.request_id,
                            decision,
                        },
                    )
                    .await;
                }
                Event::TurnFinished {
                    reason, evidence, ..
                } => return (reason, evidence.map(|e| *e)),
                _ => {}
            }
        }
    }

    async fn evidence(&mut self, text: &str) -> TaskEvidence {
        self.turn(text).await.1.expect("the turn changed files")
    }
}

/// The evidence of the session as it stands now, newest first.
async fn live(app: &App, session: &str) -> Vec<TaskEvidence> {
    let command = Command::GetQuality {
        seen: None,
        project_path: "somewhere else".into(),
        session_id: Some(session.into()),
    };
    match ok(app, command).await {
        ResponseData::Quality { evidence, quality } => {
            assert!(quality.commands.is_empty() && quality.file_path.is_empty());
            evidence.expect("evidence was asked for")
        }
        other => panic!("unexpected {other:?}"),
    }
}

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

fn write(id: &str, path: &str, text: &str) -> Reply {
    call(id, "write_file", json!({ "path": path, "content": text }))
}

fn shell(id: &str, command: &str) -> Reply {
    call(id, "shell", json!({ "command": command }))
}

fn gaps(evidence: &TaskEvidence) -> Vec<EvidenceGapKind> {
    evidence.gaps.iter().map(|g| g.kind).collect()
}

#[tokio::test]
async fn the_words_of_the_agent_prove_nothing() {
    let mut b = Bench::new(
        vec![
            write("c1", "src/a.txt", "one\n2\nthree\n"),
            Reply::text("Done. All tests pass, 128 of 128."),
            Reply::text("Hello."),
            shell("c2", "git status"),
            Reply::text("Looked."),
        ],
        false,
    )
    .await;
    let e = b.evidence("Change a.").await;
    assert_eq!(e.outcome, EvidenceOutcome::Unverified);
    assert!(e.checks.is_empty(), "{e:#?}");
    assert_eq!(gaps(&e), [EvidenceGapKind::NoChecks]);
    assert_eq!(e.request, "Change a.");
    assert_eq!(e.files.len(), 1);
    let file = &e.files[0];
    assert_eq!(
        (file.path.as_str(), file.added, file.removed),
        ("src/a.txt", Some(2), Some(1))
    );
    assert_eq!(e.engines[0].name, "Test provider");
    assert_eq!(e.engines[0].model.as_deref(), Some("m"));
    assert_eq!(e.branch.as_deref(), Some("main"));
    assert!(e.commit.is_some() && e.uncommitted);
    // A turn that changed nothing has no card, whatever ran in it.
    assert!(b.turn("Hi.").await.1.is_none());
    assert!(b.turn("Look.").await.1.is_none());
}

#[tokio::test]
async fn a_check_counts_for_the_files_it_saw() {
    let mut b = Bench::new(
        vec![
            // The first turn: checked, then changed again.
            write("c1", "src/a.txt", "1\n"),
            shell("c2", RUNNER),
            write("c3", "src/b.txt", "2\n"),
            Reply::text("Tests pass."),
            // The second: red, fixed, green.
            shell("d1", "git rm -q --cached ok.txt; rm ok.txt"),
            shell("d2", RUNNER),
            write("d3", "ok.txt", "x"),
            shell("d4", RUNNER),
            Reply::text("Fixed."),
        ],
        false,
    )
    .await;
    b.gate(false).await;
    let e = b.evidence("Change a.").await;
    assert_eq!(e.outcome, EvidenceOutcome::Stale);
    assert_eq!(e.checks.len(), 1, "{e:#?}");
    let c = &e.checks[0];
    assert_eq!(
        (c.kind, c.source),
        (EvidenceKind::Test, EvidenceSource::Tool)
    );
    assert_eq!((c.result, c.exit_code), (EvidenceResult::Passed, Some(0)));
    assert!(c.stale);

    let e = b.evidence("Now fix it.").await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!((e.checks.len(), e.checks[0].runs), (1, 2));
    assert!(!e.checks[0].stale);
}

#[tokio::test]
async fn it_outlives_a_restart_and_goes_out_of_date() {
    let mut b = Bench::new(
        vec![write("c1", "src/a.txt", "1\n"), Reply::text("Done.")],
        false,
    )
    .await;
    b.verify_file().await;
    let e = b.evidence("Change a.").await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.checks[0].source, EvidenceSource::Gate);
    let session = b.session.clone();
    let Bench {
        app,
        events,
        project,
        data,
        _mock,
        ..
    } = b;
    drop(events);
    drop(app);
    let app = open(data.path());
    let kept = live(&app, &session).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0], e, "the same record, still holding");
    // The history a client loads carries it too.
    let ResponseData::Session { session: snapshot } = ok(
        &app,
        Command::GetSession {
            session_id: session.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(snapshot.history.iter().any(|h| matches!(
        &h.event,
        Event::TurnFinished { evidence: Some(kept), .. } if kept.id == e.id
    )));
    // Committing the same files changes nothing; an edit of any file by anybody does.
    git(project.path(), &["add", "-A"]);
    git(project.path(), &["commit", "-qm", "done"]);
    assert_eq!(live(&app, &session).await[0].changed_since, Some(false));
    fs::write(project.path().join("ok.txt"), "by hand").unwrap();
    assert_eq!(live(&app, &session).await[0].changed_since, Some(true));
}

#[tokio::test]
async fn a_change_by_a_shell_command_and_its_commit_belong_to_the_turn() {
    let mut b = Bench::new(
        vec![
            shell("c1", "echo more >> src/a.txt; git commit -qam more"),
            shell("c2", &format!("{RUNNER} | cat")),
            shell("c3", &format!("{RUNNER}; git status")),
            Reply::text("Committed, tests pass."),
        ],
        false,
    )
    .await;
    let e = b.evidence("Add a line.").await;
    assert_eq!(e.files.len(), 1);
    assert_eq!(e.files[0].path, "src/a.txt");
    assert!(!e.uncommitted);
    // The exit codes were those of other programs.
    assert_eq!(e.outcome, EvidenceOutcome::Unverified, "{e:#?}");
    assert_eq!(
        gaps(&e),
        [EvidenceGapKind::ExitHidden, EvidenceGapKind::ExitHidden]
    );
}

#[tokio::test]
async fn a_check_by_a_subagent_counts_for_the_turn_that_sent_it() {
    let task =
        json!({ "mode": "subagent", "tasks": [{ "task": "Run the tests.", "title": "Tests" }] });
    let mut b = Bench::new(
        vec![
            write("c1", "src/a.txt", "1\n"),
            call("c2", "delegate", task),
            shell("s1", RUNNER),
            Reply::text("Green."),
            Reply::text("Done."),
        ],
        false,
    )
    .await;
    b.gate(false).await;
    let e = b.evidence("Change a.").await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.checks[0].source, EvidenceSource::Tool);
}

#[tokio::test]
async fn a_check_the_user_refused_is_not_a_check() {
    let mut b = Bench::new(
        vec![write("c1", "src/a.py", "x = 1\n"), Reply::text("Done.")],
        false,
    )
    .await;
    // Found from the project's files: asked about, and refused.
    fs::write(b.root().join("pytest.ini"), "").unwrap();
    git(b.root(), &["add", "-A"]);
    git(b.root(), &["commit", "-qm", "ini"]);
    b.mode(PermissionMode::AcceptEdits).await;
    b.allow = false;
    let (end, e) = b.turn("Change a.").await;
    let e = e.unwrap();
    assert_eq!(end, TurnEnd::Finished);
    assert_eq!(e.outcome, EvidenceOutcome::Unverified, "{e:#?}");
    assert_eq!(gaps(&e), [EvidenceGapKind::NotAllowed]);
    assert_eq!(e.gaps[0].name.as_deref(), Some("python -m pytest -q"));
}

#[tokio::test]
async fn the_gate_that_gave_up_is_a_failure() {
    let mut b = Bench::new(
        vec![
            write("c1", "src/a.txt", "1\n"),
            Reply::text("Done."),
            Reply::text("Still done."),
        ],
        false,
    )
    .await;
    b.verify_file().await;
    fs::remove_file(b.root().join("ok.txt")).unwrap();
    let (end, e) = b.turn("Change a.").await;
    let e = e.unwrap();
    assert_eq!(end, TurnEnd::Error);
    assert_eq!(e.outcome, EvidenceOutcome::Failed);
    assert_eq!((e.checks[0].exit_code, e.checks[0].runs), (Some(1), 2));
    assert_eq!(e.request, "Change a.", "not the text Henia sent back");
    assert!(gaps(&e).is_empty(), "{e:#?}");
}

#[tokio::test]
async fn no_secret_and_no_folder_is_kept() {
    let mut b = Bench::new(
        vec![
            write("c1", "src/a.txt", "1\n"),
            shell("c2", &format!("{RUNNER} --note={{{{secret:DEPLOY_KEY}}}}")),
            Reply::text("Done."),
        ],
        false,
    )
    .await;
    let value = "s3cr3t-value-9f2c";
    ok(
        &b.app,
        Command::SaveSecret {
            secret: SecretInput {
                id: None,
                name: "DEPLOY_KEY".into(),
                description: String::new(),
                scope: SecretScope::Global,
                kind: Default::default(),
                value: Some(value.into()),
                allowed_commands: Vec::new(),
                allowed_domains: Vec::new(),
            },
        },
    )
    .await;
    let root = b.root().display().to_string();
    let e = b.evidence(&format!("Use {value} once in {root}.")).await;
    assert_eq!(e.checks.len(), 1, "{e:#?}");
    let text = serde_json::to_string(&e).unwrap();
    let folder = b.root().file_name().unwrap().to_string_lossy().into_owned();
    assert!(!text.contains(value) && !text.contains(&folder), "{text}");
    // Nor in what is stored of it.
    let db = rusqlite::Connection::open(b.data.path().join("henia.db")).unwrap();
    for query in [
        "SELECT body || tree FROM evidence",
        "SELECT body FROM events WHERE body LIKE '%TurnFinished%'",
    ] {
        let stored: String = db.query_row(query, [], |r| r.get(0)).unwrap();
        assert!(stored.contains(&e.id), "{query}");
        assert!(!stored.contains(value), "{query}");
    }
}

// ---------------------------------------------------------------------------------------
// External agents

fn steps(steps: Value) -> String {
    format!("steps {steps}")
}

#[tokio::test]
async fn an_external_agent_gets_the_same_card() {
    let mut b = Bench::new(Vec::new(), true).await;
    b.verify_file().await;
    let e = b
        .evidence(&steps(json!([
            { "terminal": RUNNER },
            // Written by the agent itself: Henia sees the file, not the tool.
            { "write": "src/a.txt", "text": "one\nthree\n" },
            { "say": "All tests pass." }
        ])))
        .await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.files.len(), 1);
    assert_eq!((e.files[0].added, e.files[0].removed), (Some(1), Some(1)));
    // The gate ran the same command after the change: the last run counts.
    assert_eq!((e.checks.len(), e.checks[0].runs), (1, 2));
    assert_eq!(e.checks[0].source, EvidenceSource::Gate);
    assert_eq!(e.engines.len(), 1, "{:?}", e.engines);
    assert_eq!(e.engines[0].name, "Mock agent");
    assert_eq!(e.engines[0].model.as_deref(), Some("Fast"));
    let kept = live(&b.app, &b.session).await;
    assert_eq!(kept[0].id, e.id);
}

#[tokio::test]
async fn the_tool_log_of_an_external_agent_counts_with_an_exit_code_only() {
    let mut b = Bench::new(Vec::new(), true).await;
    b.gate(false).await;
    let log = |status: &str, output: Value, text: &str| json!({ "command": "pytest -q", "status": status, "output": output, "text": text });
    let change = |n: u32| json!({ "write": "src/a.txt", "text": format!("{n}\n") });

    // "completed" is not an exit code.
    let done = log("completed", Value::Null, "5 passed");
    let e = b.evidence(&steps(json!([change(1), done]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Unverified, "{e:#?}");
    assert_eq!(gaps(&e), [EvidenceGapKind::NoExitCode]);

    let green = log("completed", json!({ "exit_code": 0 }), "5 passed");
    let e = b.evidence(&steps(json!([change(2), green]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.checks[0].source, EvidenceSource::AgentLog);

    // Green, then changed.
    let e = b.evidence(&steps(json!([green, change(3)]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Stale, "{e:#?}");

    let red = log("failed", Value::Null, "Exit code 2\n1 failed");
    let e = b.evidence(&steps(json!([change(4), red]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Failed, "{e:#?}");
    assert_eq!(e.checks[0].exit_code, Some(2));
}

#[tokio::test]
async fn a_terminal_of_the_agent_itself_names_its_exit_code_and_output() {
    let mut b = Bench::new(Vec::new(), true).await;
    b.gate(false).await;
    let ran = |status: &str, exit: Value, text: &str| json!({ "own_terminal": "pytest -q", "status": status, "exit": exit, "text": text });
    let change = |n: u32| json!({ "write": "src/a.txt", "text": format!("{n}\n") });

    let green = ran("completed", json!(0), "5 passed");
    let e = b.evidence(&steps(json!([change(1), green]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.checks[0].source, EvidenceSource::AgentLog);

    let red = ran("failed", json!(1), "1 failed");
    let e = b.evidence(&steps(json!([change(2), red]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Failed, "{e:#?}");
    assert_eq!(e.checks[0].exit_code, Some(1));

    // It went to the background, or was interrupted: the agent names no code.
    let unknown = ran("completed", Value::Null, "running");
    let e = b.evidence(&steps(json!([change(3), unknown]))).await;
    assert_eq!(e.outcome, EvidenceOutcome::Unverified, "{e:#?}");

    let ResponseData::Session { session } = ok(
        &b.app,
        Command::GetSession {
            session_id: b.session.clone(),
        },
    )
    .await
    else {
        panic!("expected a session")
    };
    let shown: Vec<(String, Option<i32>)> = session
        .messages
        .iter()
        .filter_map(|m| match &m.tool_result {
            Some(ToolResult::Command {
                output, exit_code, ..
            }) => Some((output.clone(), *exit_code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        shown,
        [
            ("5 passed".to_string(), Some(0)),
            ("1 failed".to_string(), Some(1)),
            ("running".to_string(), None)
        ]
    );
}

#[tokio::test]
async fn a_terminal_is_judged_by_what_ran_in_it() {
    let mut b = Bench::new(Vec::new(), true).await;
    b.gate(false).await;
    // The call says `pytest`, the terminal runs something else.
    let e = b
        .evidence(&steps(json!([
            { "write": "src/a.txt", "text": "1\n" },
            { "terminal": "echo 5 passed", "command": "pytest -q" }
        ])))
        .await;
    assert_eq!(e.outcome, EvidenceOutcome::Unverified, "{e:#?}");
    assert!(e.checks.is_empty(), "{e:#?}");
    let e = b
        .evidence(&steps(json!([
            { "write": "src/a.txt", "text": "2\n" },
            { "terminal": RUNNER, "command": "Run the tests" }
        ])))
        .await;
    assert_eq!(e.outcome, EvidenceOutcome::Passed, "{e:#?}");
    assert_eq!(e.checks[0].source, EvidenceSource::Tool);
}

#[test]
fn an_event_from_before_the_card_is_read() {
    let old = json!({ "type": "TurnFinished", "reason": "finished",
        "usage": { "prompt_tokens": 1, "completion_tokens": 2, "reasoning_tokens": 0 }, "cost": null });
    let event: Event = serde_json::from_value(old).unwrap();
    assert!(matches!(&event, Event::TurnFinished { evidence: None, .. }));
    // And a turn without a card is written as it always was.
    assert!(!serde_json::to_string(&event).unwrap().contains("evidence"));
}
