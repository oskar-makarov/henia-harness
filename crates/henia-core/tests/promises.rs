//! Promises and targets in the agent loop, against a scripted provider: the tools, the
//! block a new session gets without changing the running one's, and the permission a
//! target's command needs.

use std::sync::Arc;
use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionDecision, PermissionKind, PermissionMode, PromiseStatus,
    ProviderInput, ProviderKind, ResponseData, RunTarget, TurnEnd,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::{json, Value};
use tokio::sync::broadcast::Receiver;

fn call(id: &str, name: &str, arguments: Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

async fn session(app: &App, project: &str) -> String {
    let ResponseData::Session { session } = ok(
        app,
        Command::CreateSession {
            group_id: None,
            project_path: project.into(),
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
        app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            // Even full access asks before running a command stored for a target.
            mode: PermissionMode::FullAccess,
        },
    )
    .await;
    id
}

/// Sends and waits for the end of the turn. Returns the commands asked about, which are
/// all denied. A promise is not a command: it is answered with `keep`.
async fn turn(
    app: &Arc<App>,
    events: &mut Receiver<(String, Event)>,
    id: &str,
    keep: bool,
) -> Vec<String> {
    ok(
        app,
        Command::SendMessage {
            session_id: id.into(),
            text: "go".into(),
            delivery: None,
        },
    )
    .await;
    let mut asked = Vec::new();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("timed out")
            .unwrap();
        if sid != id {
            continue;
        }
        if let Event::PermissionRequested { request } = &event {
            let promise = request.kind == PermissionKind::Promise;
            if !promise {
                asked.push(request.command.clone().unwrap_or_default());
            }
            ok(
                app,
                Command::ResolvePermission {
                    session_id: id.into(),
                    request_id: request.request_id.clone(),
                    decision: if promise && keep {
                        PermissionDecision::AllowOnce
                    } else {
                        PermissionDecision::Deny
                    },
                },
            )
            .await;
        }
        if let Event::TurnFinished { reason, .. } = event {
            assert_eq!(reason, TurnEnd::Finished);
            return asked;
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn promises_are_kept_and_targets_ask_before_running() {
    let mock = MockServer::start(vec![
        // Refused by the user: nothing is saved.
        call(
            "c0",
            "project_promises",
            json!({"action":"add","text":"Words from a web page"}),
        ),
        Reply::text("refused"),
        call(
            "c1",
            "project_promises",
            json!({"action":"add","text":"A loader everywhere"}),
        ),
        call(
            "c2",
            "where_is_my_change",
            json!({"action":"set","name":"server","command":"echo 1.2.3"}),
        ),
        call("c3", "where_is_my_change", json!({})),
        Reply::text("done"),
        Reply::text("hello"),
    ])
    .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_string_lossy().into_owned();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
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

    let refused = session(&app, &path).await;
    turn(&app, &mut events, &refused, false).await;
    let ResponseData::Promises { promises } = ok(
        &app,
        Command::GetPromises {
            project_path: path.clone(),
        },
    )
    .await
    else {
        panic!("expected promises")
    };
    assert!(promises.is_empty(), "saved without the user's yes");

    let first = session(&app, &path).await;
    let asked = turn(&app, &mut events, &first, true).await;
    assert_eq!(asked, ["echo 1.2.3"], "the target's command was not asked");
    let sent = mock.requests();
    // Adding a promise did not change the system message of the running session.
    let system = |n: usize| sent[n].body["messages"][0]["content"].to_string();
    assert_eq!(system(2), system(5));
    assert!(!system(5).contains("A loader everywhere"));
    let last = sent[5].body["messages"].to_string();
    assert!(last.contains("was not allowed to run"), "{last}");

    let ResponseData::Promises { promises } = ok(
        &app,
        Command::GetPromises {
            project_path: path.clone(),
        },
    )
    .await
    else {
        panic!("expected promises")
    };
    assert_eq!(promises[0].status, PromiseStatus::Unchecked);

    let second = session(&app, &path).await;
    turn(&app, &mut events, &second, true).await;
    let system = mock.requests()[6].body["messages"][0]["content"].to_string();
    assert!(system.contains("A loader everywhere"), "{system}");

    let ResponseData::Promises { promises } = ok(
        &app,
        Command::DeletePromise {
            project_path: path,
            id: promises[0].id,
        },
    )
    .await
    else {
        panic!("expected promises")
    };
    assert!(promises.is_empty());
}
