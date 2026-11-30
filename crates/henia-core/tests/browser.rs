//! The embedded browser with a real Chrome or Edge. Skipped where there is none, and in CI
//! (no browser there, and a headless browser in a container needs a sandbox setup).

use std::time::Duration;

use axum::response::Html;
use axum::routing::get;
use axum::Router;
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    BrowserControl, Command, Event, PermissionDecision, PermissionKind, ProviderInput,
    ProviderKind, ResponseData, RunTarget, ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;

const PAGE: &str = r#"<html><head><title>Start</title></head><body>
<p>Welcome to the test page.</p>
<a href="/next">next</a>
<input id="q"><input id="pw" type="password">
<button onclick="document.title = 'clicked:' + document.getElementById('q').value">Go</button>
</body></html>"#;

fn call(id: &str, name: &str, arguments: serde_json::Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

#[tokio::test]
async fn the_agent_browses_with_site_permission_and_never_types_a_password() {
    if std::env::var_os("CI").is_some() {
        eprintln!("skipped: CI has no Chrome or Edge to drive");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    if henia_core::browser::find(data.path()).is_none() {
        eprintln!("skipped: neither Chrome nor Edge is installed here");
        return;
    }
    let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", site.local_addr().unwrap());
    let router = Router::new()
        .route("/", get(|| async { Html(PAGE) }))
        .route(
            "/next",
            get(|| async { Html("<title>Next</title><p>Second page</p>") }),
        );
    tokio::spawn(async move { axum::serve(site, router).await });

    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let agent = MockServer::start(vec![
        call("b1", "browser_navigate", json!({ "url": base })),
        call("b2", "browser_click", json!({ "selector": "#q" })),
        call("b3", "browser_type", json!({ "text": "hello" })),
        call("b4", "browser_click", json!({ "selector": "button" })),
        call("b5", "browser_click", json!({ "selector": "#pw" })),
        call("b6", "browser_type", json!({ "text": "hunter2" })),
        call("b7", "browser_read_text", json!({})),
        Reply::text("Done."),
    ])
    .await;
    let provider = ProviderInput {
        id: Some("main".into()),
        name: "main".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: agent.url.clone(),
        api_key: None,
        role: Default::default(),
    };
    ok(&app, Command::SaveProvider { provider }).await;
    let ResponseData::Session { session } = ok(
        &app,
        Command::CreateSession {
            group_id: None,
            project_path: project.path().display().to_string(),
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
        panic!()
    };
    let id = session.info.id;
    ok(
        &app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "Look at the site".into(),
            delivery: None,
        },
    )
    .await;

    let (mut results, mut sites, mut frames) = (Vec::new(), Vec::new(), 0);
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .expect("timed out")
            .unwrap();
        match event {
            Event::BrowserFrame { .. } => frames += 1,
            Event::PermissionRequested { request } if sid == id => {
                assert_eq!(request.kind, PermissionKind::Site);
                sites.push(request.command.clone().unwrap());
                ok(
                    &app,
                    Command::ResolvePermission {
                        session_id: id.clone(),
                        request_id: request.request_id,
                        decision: PermissionDecision::AllowAlways { prefix: None },
                    },
                )
                .await;
            }
            Event::ToolCallFinished {
                result, is_error, ..
            } if sid == id => results.push((result, is_error)),
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    // Asked once for the site, then remembered.
    assert_eq!(sites, std::slice::from_ref(&base));
    let ResponseData::BrowserSites { sites } = ok(&app, Command::ListBrowserSites).await else {
        panic!()
    };
    assert!(sites[0].allowed && sites[0].origin == base);

    let page = |i: usize| match &results[i] {
        (
            ToolResult::Browser {
                title,
                click,
                frame_path,
                text,
                ..
            },
            false,
        ) => (title.clone(), *click, frame_path.clone(), text.clone()),
        other => panic!("{i}: {other:?}"),
    };
    let (title, _, frame, _) = page(0);
    assert_eq!(title, "Start");
    assert!(std::fs::read(frame.unwrap())
        .unwrap()
        .starts_with(b"\x89PNG"));
    let (title, click, _, _) = page(3);
    assert_eq!(
        title, "clicked:hello",
        "typed into the field, then clicked the button"
    );
    assert!(click.is_some());
    // The password field: refused, the user signs in.
    assert!(results[5].1);
    let ToolResult::Text { text } = &results[5].0 else {
        panic!()
    };
    assert!(text.contains("Only the user signs in"));
    let (_, _, _, text) = page(6);
    assert!(text.unwrap().contains("Welcome to the test page."));
    assert!(frames > 0, "frames reach the UI");
    assert!(
        data.path().join("browser-profile").is_dir(),
        "the profile is in the data folder"
    );

    // While the user controls the browser, the agent's tools stay out.
    ok(
        &app,
        Command::SetBrowserControl {
            control: BrowserControl::Human,
        },
    )
    .await;
    agent.push(call("b8", "browser_screenshot", json!({})));
    agent.push(Reply::text("Waiting."));
    ok(
        &app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "And now?".into(),
            delivery: None,
        },
    )
    .await;
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::ToolCallFinished {
                result, is_error, ..
            } if sid == id => {
                assert!(is_error);
                let ToolResult::Text { text } = result else {
                    panic!()
                };
                assert!(text.contains("The user is controlling the browser"));
            }
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    // The user's own input goes through.
    ok(
        &app,
        Command::BrowserInput {
            input: henia_protocol::BrowserInput::Navigate {
                url: format!("{base}/next"),
            },
        },
    )
    .await;
    let ResponseData::Browser { browser } = ok(&app, Command::GetBrowser).await else {
        panic!()
    };
    assert!(browser.running && browser.url.unwrap().ends_with("/next"));

    // Full access opens a site never allowed before without asking, like every other tool.
    ok(
        &app,
        Command::SetBrowserControl {
            control: BrowserControl::Agent,
        },
    )
    .await;
    ok(
        &app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: henia_protocol::PermissionMode::FullAccess,
        },
    )
    .await;
    let other = base.replace("127.0.0.1", "localhost");
    agent.push(call(
        "b9",
        "browser_navigate",
        json!({ "url": format!("{other}/next") }),
    ));
    agent.push(Reply::text("Opened."));
    ok(
        &app,
        Command::SendMessage {
            session_id: id.clone(),
            text: "Open the other address".into(),
            delivery: None,
        },
    )
    .await;
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(60), events.recv())
            .await
            .unwrap()
            .unwrap();
        match event {
            Event::PermissionRequested { .. } if sid == id => panic!("full access asked"),
            Event::ToolCallFinished { is_error, .. } if sid == id => assert!(!is_error),
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    // Listed under Processes while it runs, though Edge hands its work to a new process,
    // and gone with every process of its profile once stopped.
    let browsers = |r: ResponseData| match r {
        ResponseData::Processes { processes, .. } => processes
            .into_iter()
            .filter(|p| p.kind == henia_protocol::ProcessKind::Browser)
            .count(),
        other => panic!("unexpected {other:?}"),
    };
    assert!(browsers(ok(&app, Command::ListProcesses).await) >= 1);
    ok(&app, Command::StopBrowser).await;
    assert_eq!(browsers(ok(&app, Command::ListProcesses).await), 0);
}

#[tokio::test]
async fn viewport_and_review_use_the_embedded_page_without_eyes() {
    if std::env::var_os("CI").is_some()
        || henia_core::browser::find(std::path::Path::new(".")).is_none()
    {
        eprintln!("skipped: real browser unavailable");
        return;
    }
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let site = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", site.local_addr().unwrap());
    let router = Router::new().route("/next", get(|| async {
        Html(r#"<title>Embedded page</title><button style="position:fixed;right:0;bottom:0;width:40px;height:40px" onclick="document.title=String(innerWidth)">Go</button>"#)
    }));
    tokio::spawn(async move { axum::serve(site, router).await });
    let ResponseData::Session { session } = ok(
        &app,
        Command::CreateSession {
            project_path: project.path().display().to_string(),
            group_id: None,
            agent_id: None,
            parent_id: None,
            target: None,
        },
    )
    .await
    else {
        panic!()
    };
    let id = session.info.id;
    ok(&app, Command::StartBrowser).await;
    ok(
        &app,
        Command::SetBrowserControl {
            control: BrowserControl::Human,
        },
    )
    .await;
    ok(
        &app,
        Command::BrowserInput {
            input: henia_protocol::BrowserInput::Navigate {
                url: format!("{base}/next"),
            },
        },
    )
    .await;
    let ResponseData::ReviewCapture { capture, .. } = ok(
        &app,
        Command::CaptureReview {
            session_id: id.clone(),
        },
    )
    .await
    else {
        panic!()
    };
    assert!(capture.is_none(), "Eyes has no app open");
    assert!(app
        .handle(Command::SetBrowserViewport {
            width: 0,
            height: 800
        })
        .await
        .is_err());
    // Review reads this browser even though no Eyes app is open.
    for (width, height) in [(390, 844), (1180, 620)] {
        ok(&app, Command::SetBrowserViewport { width, height }).await;
        let ResponseData::ReviewCapture {
            capture: Some(capture),
            ..
        } = ok(
            &app,
            Command::CaptureBrowserReview {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!("browser capture missing")
        };
        assert_eq!((capture.width, capture.height), (width, height));
        assert_eq!(capture.url, format!("{base}/next"));
        let ResponseData::ImageData { data_url } = ok(
            &app,
            Command::ReadImage {
                session_id: id.clone(),
                path: capture.frame_path.clone(),
            },
        )
        .await
        else {
            panic!()
        };
        assert!(data_url.starts_with("data:image/png;base64,"));
        let png = std::fs::read(&capture.frame_path).unwrap();
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (width, height));
        ok(
            &app,
            Command::BrowserInput {
                input: henia_protocol::BrowserInput::Click {
                    x: f64::from(width - 10),
                    y: f64::from(height - 10),
                },
            },
        )
        .await;
        let ResponseData::ReviewCapture {
            capture: Some(clicked),
            ..
        } = ok(
            &app,
            Command::CaptureBrowserReview {
                session_id: id.clone(),
            },
        )
        .await
        else {
            panic!()
        };
        assert_eq!(clicked.title, width.to_string());
        let comment = henia_protocol::ReviewComment {
            id: format!("browser-{width}"),
            frame_path: capture.frame_path,
            url: capture.url,
            title: capture.title,
            width,
            height,
            selector: None,
            rect: None,
            x: f64::from(width - 10),
            y: f64::from(height - 10),
            comment: "Проверка текущего браузера".into(),
            resolved: false,
            submitted: false,
        };
        let ResponseData::ReviewDraft { draft } = ok(
            &app,
            Command::AddReviewComment {
                session_id: id.clone(),
                comment,
            },
        )
        .await
        else {
            panic!()
        };
        assert_eq!(draft.comments.last().unwrap().width, width);
    }
    ok(
        &app,
        Command::SetBrowserControl {
            control: BrowserControl::Agent,
        },
    )
    .await;
    assert!(app
        .handle(Command::CaptureBrowserReview {
            session_id: id.clone()
        })
        .await
        .is_err());

    ok(&app, Command::StopBrowser).await;
}
