//! The `auto` permission mode: rules decide what they can, a judge model the unclear rest,
//! the user what cannot be undone. Every decision is kept with its reason.

use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    AutoDecider, AutoDecision, AutoOutcome, AutoSettings, Command, Event, PermissionDecision,
    PermissionMode, ProviderInput, ProviderKind, ResponseData,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;

fn call(id: &str, name: &str, arguments: serde_json::Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

async fn provider(app: &App, id: &str, url: &str) {
    let provider = ProviderInput {
        id: Some(id.into()),
        name: id.into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: url.into(),
        api_key: None,
        role: Default::default(),
    };
    ok(app, Command::SaveProvider { provider }).await;
}

/// Runs one turn, denying every question, and returns the decisions and the asked commands.
async fn turn(
    app: &App,
    events: &mut tokio::sync::broadcast::Receiver<(String, Event)>,
    session: &str,
    text: &str,
) -> (Vec<AutoDecision>, Vec<String>) {
    ok(
        app,
        Command::SendMessage {
            session_id: session.into(),
            text: text.into(),
            delivery: None,
        },
    )
    .await;
    let (mut decisions, mut asked) = (Vec::new(), Vec::new());
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if sid != session {
            continue;
        }
        match event {
            Event::AutoDecided { decision } => decisions.push(decision),
            Event::PermissionRequested { request } => {
                asked.push(
                    request
                        .command
                        .clone()
                        .or(request.path.clone())
                        .unwrap_or_default(),
                );
                ok(
                    app,
                    Command::ResolvePermission {
                        session_id: session.into(),
                        request_id: request.request_id,
                        decision: PermissionDecision::Deny,
                    },
                )
                .await;
            }
            Event::TurnFinished { .. } => return (decisions, asked),
            _ => {}
        }
    }
}

#[tokio::test]
async fn auto_mode_runs_safe_actions_asks_risky_ones_and_judges_the_unclear() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let agent = MockServer::start(vec![
        call("c1", "shell", json!({ "command": "echo hello" })),
        call(
            "c2",
            "write_file",
            json!({ "path": "out.txt", "content": "x" }),
        ),
        call("c3", "shell", json!({ "command": "rm -rf build" })),
        call("c4", "shell", json!({ "command": "python gen.py" })),
        call(
            "c5",
            "write_file",
            json!({ "path": "../elsewhere.txt", "content": "x" }),
        ),
        Reply::text("Done."),
        // With a judge.
        call("c6", "shell", json!({ "command": "python gen.py" })),
        call("c7", "shell", json!({ "command": "node tools/clean.js" })),
        call("c8", "shell", json!({ "command": "git push origin main" })),
        Reply::text("Done."),
    ])
    .await;
    let judge = MockServer::start(vec![
        Reply::text("ALLOW\nIt runs a script of the project."),
        Reply::text("ASK\nIt may delete files."),
    ])
    .await;
    provider(&app, "main", &agent.url).await;
    provider(&app, "judge", &judge.url).await;
    let ResponseData::Session { session } = ok(
        &app,
        Command::CreateSession {
            group_id: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
            parent_id: None,
            target: Some(henia_protocol::RunTarget::Henia {
                provider_id: "main".into(),
                model: "m".into(),
            }),
        },
    )
    .await
    else {
        panic!()
    };
    let id = session.info.id;
    ok(
        &app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: PermissionMode::Auto,
        },
    )
    .await;

    // Without a judge, unclear cases ask.
    let (decisions, asked) = turn(&app, &mut events, &id, "Build it").await;
    let outcomes: Vec<(AutoOutcome, AutoDecider)> = decisions
        .iter()
        .map(|d| (d.outcome, d.decided_by))
        .collect();
    assert_eq!(
        outcomes,
        [
            (AutoOutcome::Allowed, AutoDecider::Rules),
            (AutoOutcome::Allowed, AutoDecider::Rules),
            (AutoOutcome::Asked, AutoDecider::Rules),
            (AutoOutcome::Asked, AutoDecider::Rules),
            (AutoOutcome::Asked, AutoDecider::Rules),
        ]
    );
    assert_eq!(asked, ["rm -rf build", "python gen.py", "../elsewhere.txt"]);
    assert!(project.path().join("out.txt").is_file());
    assert_eq!(decisions[2].reason, "deletes files");
    assert!(decisions[3].reason.contains("there is no judge model"));
    assert_eq!(decisions[4].reason, "outside the project");
    assert!(judge.requests().is_empty());

    // With a judge: it decides the unclear, never what cannot be undone.
    let settings = AutoSettings {
        judge_provider_id: Some("judge".into()),
        judge_model: Some("small".into()),
    };
    ok(
        &app,
        Command::SetAutoSettings {
            settings: settings.clone(),
        },
    )
    .await;
    let ResponseData::AutoSettings { settings: saved } = ok(&app, Command::GetAutoSettings).await
    else {
        panic!()
    };
    assert_eq!(saved, settings);
    let (decisions, asked) = turn(&app, &mut events, &id, "Generate the files").await;
    let judged: Vec<(&str, AutoOutcome, AutoDecider)> = decisions
        .iter()
        .map(|d| (d.command.as_deref().unwrap(), d.outcome, d.decided_by))
        .collect();
    assert_eq!(
        judged,
        [
            ("python gen.py", AutoOutcome::Allowed, AutoDecider::Judge),
            (
                "node tools/clean.js",
                AutoOutcome::Asked,
                AutoDecider::Judge
            ),
            (
                "git push origin main",
                AutoOutcome::Asked,
                AutoDecider::Rules
            ),
        ]
    );
    assert_eq!(decisions[0].reason, "It runs a script of the project.");
    assert_eq!(asked, ["node tools/clean.js", "git push origin main"]);
    let requests = judge.requests();
    assert_eq!(requests.len(), 2);
    let question = requests[0].body["messages"][1]["content"].as_str().unwrap();
    assert!(question.contains("python gen.py") && question.contains("Generate the files"));
    assert_eq!(requests[0].body["model"], "small");

    // The judge's requests are spending of the session, on their own row.
    let ResponseData::Usage { report } = ok(
        &app,
        Command::GetUsage {
            session_id: Some(id.clone()),
        },
    )
    .await
    else {
        panic!()
    };
    let judge_row = report
        .by_purpose
        .iter()
        .find(|g| g.key == "auto judge")
        .expect("an auto judge row");
    assert_eq!(judge_row.totals.requests, 2);
    assert_eq!(
        judge_row.totals.unknown_cost_requests, 2,
        "no price known: unknown, not free"
    );
    assert!(report.by_purpose.iter().any(|g| g.key == "chat"));

    // The decisions stay in the session's history.
    let store = henia_core::store::Store::open(&data.path().join("henia.db")).unwrap();
    let kept = store
        .load_events(&id)
        .unwrap()
        .into_iter()
        .filter(|e| matches!(e.event, Event::AutoDecided { .. }))
        .count();
    assert_eq!(kept, 8);
}
