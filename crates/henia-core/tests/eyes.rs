//! App eyes and the layout check with a real Chrome or Edge: pages with known problems are
//! found out rule by rule, a clean page gives nothing, and the agent's tools work end to
//! end. One test, so only one browser runs at a time. Skipped where there is none, and in
//! CI (no browser there).

use std::time::Duration;

use axum::response::Html;
use axum::routing::get;
use axum::Router;
use henia_core::app_eyes::{Eyes, Raw, View};
use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    AppTheme, Command, Event, PermissionDecision, ProviderInput, ProviderKind, ResponseData,
    RunTarget, ToolResult, UiRule,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;

const SCROLLABLE: &str = r##"<!doctype html><html><head><style>
html,body{margin:0;overflow:hidden;background:white;color:#111;font:16px Arial}
#scrollable{position:absolute;left:16px;top:16px;width:500px;overflow:auto;white-space:nowrap}
#wide-content{display:inline-block;width:1000px;height:32px;background:#eee}
#catalog-head{display:grid;grid-template-columns:40px 1fr 32px;align-items:center;gap:16px;position:absolute;top:80px;left:16px;width:400px}
#monogram{display:grid;place-items:center;height:40px;background:#eee;font-size:12px}
button{width:32px;height:32px;padding:8px;border:0;background:#eee}svg{width:16px;height:16px}
</style></head><body>
<div id="scrollable"><span id="wide-content">Long source code that can be reached by horizontal scrolling</span></div>
<div id="catalog-head"><span id="monogram">AB</span><div><b>Catalog title</b><p>Separate description</p></div><button aria-label="Close"><svg><path d="M0 0L16 16" stroke="black"/></svg></button></div>
</body></html>"##;

/// A page built right: nothing in it may be reported.
const CLEAN: &str = r##"<!doctype html><html><head><title>Clean</title><style>
  body { margin: 0; font: 16px Arial, sans-serif; color: #1a1a1a; background: #fff; }
  header { display: flex; align-items: center; gap: 8px; height: 48px; padding: 0 16px; border-bottom: 1px solid #ccc; }
  header svg { width: 16px; height: 16px; }
  /* Arial sits a pixel high in a centered box: the label moves down one pixel. */
  header span { padding-top: 2px; }
  button { font: inherit; min-width: 32px; height: 32px; padding: 0 12px; border: 1px solid #555; background: #fff; color: #1a1a1a; border-radius: 6px; }
  .list { height: 120px; overflow: auto; border: 1px solid #ccc; margin: 16px; }
  .list p { margin: 8px; }
  .name { width: 120px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; margin: 16px; }
  .grid { display: grid; grid-template-columns: repeat(3, 1fr); gap: 12px; margin: 16px; }
  .card { border: 1px solid #ccc; padding: 12px; border-radius: 8px; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .drawer { position: fixed; left: 0; top: 0; width: 240px; height: 100%; background: #eee; transform: translateX(-100%); }
  .blob { position: absolute; right: 24px; top: 60px; width: 80px; height: 80px; border-radius: 50%; background: #f0e6d0; }
  .spin { width: 20px; height: 20px; border: 2px solid #ccc; border-top-color: #333; border-radius: 50%; animation: s 1s linear infinite; margin: 16px; }
  @keyframes s { to { transform: rotate(360deg); } }
  hr { border: 0; border-top: 1px solid #ccc; margin: 8px 16px; }
  .row { display: flex; gap: 8px; margin: 16px; }
  p a { color: #0645ad; }
  /* Patterns of Henia's own UI that are right and were once reported. */
  .shell { display: flex; flex-direction: column; height: 220px; margin: 16px; border: 1px solid #ccc; }
  .feed { flex: 1; overflow: auto; margin-bottom: -40px; padding-bottom: 40px; }
  .feed button { display: block; margin: 8px; }
  .composer { position: relative; height: 40px; background: #fff; border-top: 1px solid #ccc; }
  .composer button { margin: 4px; }
  .drawer-open { position: fixed; right: 0; top: 0; width: 200px; height: 100px; background: #f4f4f4; z-index: 5; }
  .drawer-open button { margin: 12px; }
  .marker { position: absolute; left: 40px; top: 600px; width: 20px; height: 20px; border: 2px solid #c60; background: #fdebd0; border-radius: 50%; pointer-events: none; }
  .virtual { height: 60px; overflow: auto; background: #eef; margin: 16px; }
  .virtual > div { height: 400px; }
  .chiprow { display: flex; width: 120.4px; overflow: hidden; white-space: nowrap; margin: 16px; }
  .chiprow span { flex: none; width: 60.6px; }
  .badge { display: inline-grid; place-items: center; width: 24px; height: 24px; border-radius: 50%; background: #333; color: #fff; margin: 16px; }
  .row-grid { display: grid; grid-template-columns: 16px 1fr; align-items: center; gap: 8px; margin: 16px; width: 240px; }
  .dot { width: 8px; height: 8px; border-radius: 50%; background: #2a7; }
</style></head><body>
<header><svg viewBox="0 0 16 16"><circle cx="8" cy="8" r="7" fill="#333"/></svg><span>Projects</span><button>New</button></header>
<span class="sr">Screen reader text that is clipped on purpose</span>
<nav class="drawer"><a href="#a">Hidden menu item</a></nav>
<div class="blob" aria-hidden="true"></div>
<div class="list"><p>One</p><p>Two</p><p>Three</p><p>Four</p><p>Five</p><p>Six</p><p>Seven</p></div>
<div class="name" title="A very long project name that is cut with an ellipsis">A very long project name that is cut with an ellipsis</div>
<hr>
<div class="grid"><div class="card">A</div><div class="card">B</div><div class="card">C</div><div class="card">D</div><div class="card">E</div><div class="card">F</div></div>
<div class="spin" role="status" aria-label="Loading"></div>
<div class="row"><button>Save</button><button>Cancel</button></div>
<p>Read the <a href="#guide">guide</a> first.</p>
<div class="shell"><div class="feed"><button>One</button><button>Two</button><button>Three</button><button>Four</button><button>Five</button><button>Six</button></div><div class="composer"><button>Send</button></div></div>
<aside class="drawer-open"><button>Close drawer</button></aside>
<div class="marker"></div>
<div class="virtual"><div></div></div>
<div class="chiprow"><span>First</span><span>Second</span></div>
<span class="badge">3</span>
<div class="row-grid"><span class="dot"></span><span>Running</span></div>
</body></html>"##;

/// A page with one known problem per element, each found by its id.
const BROKEN: &str = r##"<!doctype html><html><head><title>Broken</title><style>
  body { margin: 0; font: 14px Arial, sans-serif; color: #1a1a1a; background: #fff; }
  section { margin: 12px; }
  #icon-low { display: flex; align-items: center; gap: 8px; font: 24px "Segoe UI", sans-serif; height: 40px; }
  #icon-low svg { width: 24px; height: 24px; }
  #chips { display: flex; gap: 8px; width: 200px; overflow: hidden; white-space: nowrap; }
  #chips span { padding: 4px 8px; border: 1px solid #888; }
  #wide { width: 1100px; height: 10px; background: #eef; }
  #stuck { height: 60px; overflow: hidden; border: 1px solid #888; }
  #stuck p { margin: 4px; }
  #empty { width: 200px; height: 60px; border: 2px solid #888; }
  #pale { color: #999; }
  #tiny button { width: 16px; height: 16px; padding: 0; margin-right: 2px; }
  #stack { position: relative; height: 40px; }
  #stack button { position: absolute; left: 0; top: 0; width: 120px; height: 32px; }
  #stack #cover { left: 30px; }
  #cut-text { width: 80px; overflow: hidden; white-space: nowrap; }
  #cards { display: grid; grid-template-columns: repeat(3, 100px); gap: 10px; }
  #cards div { height: 40px; border: 1px solid #888; }
  #cards div.ghost { border: 0; height: auto; }
  #holes { display: grid; grid-template-columns: repeat(3, 100px); gap: 10px; }
  #holes div { height: 30px; border: 1px solid #888; }
  #holes .two { grid-column: span 2; }
</style></head><body>
<section id="icon-low"><svg viewBox="0 0 24 24"><rect width="24" height="24" fill="#333"/></svg><span>Hello Henia</span></section>
<section id="chips"><span>Alpha</span><span>Beta</span><span>Gamma</span><span id="chip-cut">Delta</span><span>Epsilon</span></section>
<section id="wide"></section>
<section id="stuck"><p>Line one</p><p>Line two</p><p>Line three</p><p>Line four</p><p>Line five</p></section>
<section id="empty"></section>
<section><p id="pale">Pale text that is hard to read</p></section>
<section id="tiny"><button id="tiny-a">a</button><button id="tiny-b">b</button></section>
<section id="stack"><button id="under">Under</button><button id="cover">Cover</button></section>
<section><div id="cut-text">This text is cut off</div></section>
<section id="cards"><div>1</div><div>2</div><div>3</div><div class="ghost"></div></section>
<section id="holes"><div>a</div><div>b</div><div class="two">c</div></section>
</body></html>"##;

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn found(raws: &[Raw], rule: UiRule, id: &str) -> bool {
    raws.iter()
        .any(|r| r.rule == rule && r.selector.contains(id))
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

async fn assert_stopped(arg: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while running_with(arg) != 0 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        running_with(arg),
        0,
        "the app is stopped with all it started"
    );
}

#[tokio::test]
async fn the_layout_check_finds_what_is_broken_and_nothing_on_a_clean_page() {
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
        .route("/clean", get(|| async { Html(CLEAN) }))
        .route("/scrollable", get(|| async { Html(SCROLLABLE) }))
        .route("/broken", get(|| async { Html(BROKEN) }))
        .route(
            "/next",
            get(|| async { Html("<title>Next</title><h1>Second page</h1><button id='dismiss' onclick='this.remove()'>Dismiss</button>") }),
        );
    tokio::spawn(async move { axum::serve(site, router).await });
    let profile_arg = format!(
        "--user-data-dir={}",
        data.path().join("app-profile").display()
    );

    // The rules, straight on the page.
    let eyes = Eyes::default();
    eyes.set_view(View {
        width: 800,
        height: 600,
        theme: AppTheme::Light,
        locale: None,
    });
    eyes.open_url(data.path(), &format!("{base}/clean"))
        .await
        .unwrap();
    let clean = eyes.check_now(None).await.unwrap();
    assert!(clean.is_empty(), "a clean page: {clean:#?}");

    eyes.navigate(&format!("{base}/scrollable")).await.unwrap();
    let scrollable = eyes.check_now(None).await.unwrap();
    assert!(
        scrollable.is_empty(),
        "reachable scroll content and separate header controls: {scrollable:#?}"
    );

    eyes.navigate(&format!("{base}/broken")).await.unwrap();
    let broken = eyes.check_now(None).await.unwrap();
    for (rule, id) in [
        (UiRule::IconText, "icon-low"),
        (UiRule::Clipped, "chip-cut"),
        (UiRule::PageScroll, "wide"),
        (UiRule::NoScroll, "stuck"),
        (UiRule::EmptyBox, "empty"),
        (UiRule::Contrast, "pale"),
        (UiRule::TapTarget, "tiny-a"),
        (UiRule::Overlap, "under"),
        (UiRule::TextCut, "cut-text"),
        (UiRule::Grid, "ghost"),
        (UiRule::Grid, "two"),
    ] {
        assert!(found(&broken, rule, id), "{rule:?} on #{id}: {broken:#?}");
    }
    // Each finding is where its element is: the boxes are measured, not guessed.
    let pale = broken.iter().find(|r| r.rule == UiRule::Contrast).unwrap();
    assert_eq!(pale.measure, "2.85:1");
    let icon = broken.iter().find(|r| r.rule == UiRule::IconText).unwrap();
    assert!(icon.measure.starts_with('+'), "the text sits low: {icon:?}");

    // Several sizes and both themes, each problem once with the shots it is in.
    let shots_dir = tempfile::tempdir().unwrap();
    let (shots, findings) = eyes
        .check(
            &[(800, 600), (1280, 800)],
            &[AppTheme::Light, AppTheme::Dark],
            None,
            shots_dir.path(),
        )
        .await
        .unwrap();
    assert_eq!(shots.len(), 4);
    assert!(shots
        .iter()
        .all(|s| std::fs::read(s.frame_path.as_ref().unwrap())
            .unwrap()
            .starts_with(b"\x89PNG")));
    let empty = findings
        .iter()
        .find(|f| f.rule == UiRule::EmptyBox)
        .unwrap();
    assert_eq!(empty.shots, vec![0, 1, 2, 3]);
    // Wider than the page: no sideways scroll at 1280.
    let wide = findings
        .iter()
        .find(|f| f.rule == UiRule::PageScroll)
        .unwrap();
    assert_eq!(wide.shots, vec![0, 1]);
    assert_eq!(eyes.view().width, 800, "back to the view it was in");

    // The locale: set, changed and cleared, for navigator.language and Intl alike.
    let language = || async {
        let v = eyes
            .script("[navigator.language, Intl.DateTimeFormat().resolvedOptions().locale]")
            .await
            .unwrap();
        (
            v[0].as_str().unwrap().to_string(),
            v[1].as_str().unwrap().to_string(),
        )
    };
    let default = language().await;
    for locale in ["ru", "ar", "de-DE"] {
        eyes.set_view(View {
            locale: Some(locale.into()),
            ..eyes.view()
        });
        eyes.apply().await.unwrap();
        let (nav, intl) = language().await;
        assert_eq!(nav, locale);
        assert!(intl.starts_with(locale), "{locale}: Intl reads {intl}");
    }
    eyes.set_view(View {
        locale: None,
        ..eyes.view()
    });
    eyes.apply().await.unwrap();
    assert_eq!(language().await, default, "back to the default");

    eyes.close().await;
    assert_eq!(running_with(&profile_arg), 0, "nothing is left running");

    // A desktop app built with web tech, started by a command: Edge stands in for an
    // Electron app (the port switch goes at the end of the command). The shell ends at
    // once; the program it started is found and stopped by its marker.
    let edge = henia_core::browser::find(data.path()).unwrap();
    let app_profile = tempfile::tempdir().unwrap();
    let app_arg = format!("--user-data-dir={}", app_profile.path().display());
    let command = format!(
        "& '{}' --headless=new --no-first-run '{}' about:blank",
        edge.display(),
        app_arg
    );
    let started = Eyes::default();
    started
        .open_app(
            &command,
            data.path(),
            henia_core::app_eyes::Runtime::Electron,
            Duration::from_secs(60),
        )
        .await
        .unwrap();
    assert!(started.is_open().await);
    assert_eq!(started.where_now().await.unwrap().0, "about:blank");
    assert!(running_with(&app_arg) > 0);
    started.close().await;
    assert_stopped(&app_arg).await;
    // A command that fails says so and leaves nothing behind.
    let failed = started
        .open_app(
            "exit 3",
            data.path(),
            henia_core::app_eyes::Runtime::WebView2,
            Duration::from_secs(20),
        )
        .await
        .unwrap_err();
    assert!(failed.contains("ended"), "{failed}");
    assert!(!started.is_open().await);

    // The agent's tools, end to end.
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let call = |id: &str, name: &str, arguments: serde_json::Value| {
        Reply::tool_calls(&[(id, name, &arguments.to_string())])
    };
    let agent = MockServer::start(vec![
        call("e1", "app_open", json!({ "url": format!("{base}/broken") })),
        call(
            "e2",
            "app_view",
            json!({ "size": "1100x720", "theme": "dark", "locale": "ru" }),
        ),
        call(
            "e3",
            "app_act",
            json!({ "action": "click", "selector": "#under" }),
        ),
        call(
            "e4",
            "ui_check",
            json!({ "sizes": ["phone"], "themes": ["light"] }),
        ),
        call(
            "e5",
            "app_act",
            json!({ "action": "navigate", "url": format!("{base}/next") }),
        ),
        call(
            "e6",
            "app_act",
            json!({ "action": "click", "selector": "#dismiss" }),
        ),
        call("e7", "app_act", json!({ "action": "close" })),
        Reply::text("Done."),
    ])
    .await;
    ok(
        &app,
        Command::SaveProvider {
            provider: ProviderInput {
                id: Some("main".into()),
                name: "main".into(),
                kind: ProviderKind::OpenaiCompatible,
                base_url: agent.url.clone(),
                api_key: None,
                role: Default::default(),
            },
        },
    )
    .await;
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
            text: "Look at my app".into(),
            delivery: None,
        },
    )
    .await;
    let mut results = Vec::new();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(90), events.recv())
            .await
            .expect("timed out")
            .unwrap();
        match event {
            Event::PermissionRequested { request } if sid == id => {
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
                call_id,
                result,
                is_error,
                ..
            } if sid == id => {
                if call_id == "e2" {
                    let ResponseData::ReviewCapture {
                        capture: Some(screen),
                        ..
                    } = ok(
                        &app,
                        Command::CaptureReview {
                            session_id: id.clone(),
                        },
                    )
                    .await
                    else {
                        panic!("the opened page must be captured for review")
                    };
                    assert_eq!((screen.width, screen.height), (1100, 720));
                    assert!(!screen.targets.is_empty());
                    let comment = henia_protocol::ReviewComment {
                        id: "review-one".into(),
                        frame_path: screen.frame_path,
                        url: screen.url,
                        title: screen.title,
                        width: screen.width,
                        height: screen.height,
                        selector: Some("#under".into()),
                        rect: None,
                        x: 10.0,
                        y: 20.0,
                        comment: "Fix this control".into(),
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
                    assert_eq!(draft.comments.len(), 1);
                    let ResponseData::ReviewDraft { draft } = ok(
                        &app,
                        Command::ResolveReviewComment {
                            session_id: id.clone(),
                            comment_id: "review-one".into(),
                            resolved: true,
                        },
                    )
                    .await
                    else {
                        panic!()
                    };
                    assert!(draft.comments[0].resolved);
                }
                results.push((result, is_error));
            }
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    assert_eq!(results.len(), 7, "{results:#?}");
    match &results[0] {
        (
            ToolResult::AppView {
                title,
                outline,
                width,
                ..
            },
            false,
        ) => {
            assert_eq!(title, "Broken");
            assert_eq!(*width, 1440, "the default size");
            assert!(outline.contains("button \"Under\" #under @"), "{outline}");
        }
        other => panic!("{other:?}"),
    }
    match &results[1] {
        (
            ToolResult::AppView {
                width,
                height,
                theme,
                locale,
                frame_path,
                ..
            },
            false,
        ) => {
            assert_eq!((*width, *height, *theme), (1100, 720, AppTheme::Dark));
            assert_eq!(locale.as_deref(), Some("ru"));
            let png = std::fs::read(frame_path.as_ref().unwrap()).unwrap();
            // The shot is as wide as the window asked for.
            assert_eq!(u32::from_be_bytes(png[16..20].try_into().unwrap()), 1100);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        &results[2],
        (ToolResult::AppView { click: Some(_), .. }, false)
    ));
    if let (ToolResult::AppView { outline, .. }, false) = &results[2] {
        assert!(
            outline.contains("#chip-cut"),
            "an action shows the resulting page, not only its target: {outline}"
        );
    }
    match &results[3] {
        (
            ToolResult::UiCheck {
                shots, findings, ..
            },
            false,
        ) => {
            assert_eq!(shots.len(), 1);
            assert_eq!((shots[0].width, shots[0].height), (390, 844));
            assert!(findings.iter().any(|f| f.rule == UiRule::EmptyBox));
        }
        other => panic!("{other:?}"),
    }
    match &results[4] {
        (ToolResult::AppView { title, locale, .. }, false) => {
            assert_eq!(title, "Next");
            assert_eq!(locale.as_deref(), Some("ru"), "the view stays");
        }
        other => panic!("{other:?}"),
    }
    match &results[5] {
        (ToolResult::AppView { title, outline, .. }, false) => {
            assert_eq!(title, "Next");
            assert!(
                !outline.contains("#dismiss"),
                "the clicked button was removed"
            );
            assert!(
                outline.contains("Second page"),
                "the resulting page is visible"
            );
        }
        other => panic!("a disappearing action target must still succeed: {other:?}"),
    }
    assert!(!results[6].1, "closed");
    app.close().await;
    assert_eq!(running_with(&profile_arg), 0, "nothing is left running");
}
