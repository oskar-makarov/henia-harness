//! Image generation on a fake Venice: the default model from the settings, typed results
//! for a grid, files in the session's data or, with the user's permission, in the project.

use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, GenerationSettings, PermissionDecision, PermissionKind, PermissionMode,
    ProviderInput, ProviderKind, ProviderRole, ResponseData, RunTarget, ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;

fn call(id: &str, arguments: serde_json::Value) -> Reply {
    Reply::tool_calls(&[(id, "generate_image", &arguments.to_string())])
}

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

/// Runs one turn, allowing every question once, and returns the tool results.
async fn turn(
    app: &App,
    events: &mut tokio::sync::broadcast::Receiver<(String, Event)>,
    session: &str,
) -> (Vec<(ToolResult, bool)>, Vec<PermissionKind>) {
    ok(
        app,
        Command::SendMessage {
            session_id: session.into(),
            text: "Draw a lighthouse".into(),
            delivery: None,
        },
    )
    .await;
    let (mut results, mut asked) = (Vec::new(), Vec::new());
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(30), events.recv())
            .await
            .unwrap()
            .unwrap();
        if sid != session {
            continue;
        }
        match event {
            Event::ToolCallFinished {
                result, is_error, ..
            } => results.push((result, is_error)),
            Event::PermissionRequested { request } => {
                asked.push(request.kind);
                ok(
                    app,
                    Command::ResolvePermission {
                        session_id: session.into(),
                        request_id: request.request_id,
                        decision: PermissionDecision::AllowOnce,
                    },
                )
                .await;
            }
            Event::TurnFinished { .. } => return (results, asked),
            _ => {}
        }
    }
}

#[tokio::test]
async fn generate_image_saves_files_and_reports_them_for_a_grid() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let lighthouse =
        json!({ "prompt": "a lighthouse", "aspect_ratio": "16:9", "variants": 2, "format": "png" });
    let agent = MockServer::start(vec![
        call("g0", lighthouse.clone()),
        Reply::text("No generator."),
        call("g1", lighthouse),
        call("g2", json!({ "prompt": "a boat", "folder": "art" })),
        call(
            "g3",
            json!({ "prompt": "a boat", "folder": "../elsewhere" }),
        ),
        Reply::text("Done."),
    ])
    .await;
    let venice = MockServer::start(Vec::new()).await;
    for (id, url, role, kind) in [
        (
            "main",
            &agent.url,
            ProviderRole::Chat,
            ProviderKind::OpenaiCompatible,
        ),
        (
            "venice",
            &venice.url,
            ProviderRole::Generation,
            ProviderKind::Venice,
        ),
    ] {
        let provider = ProviderInput {
            id: Some(id.into()),
            name: id.into(),
            kind,
            base_url: url.clone(),
            api_key: None,
            role,
        };
        ok(&app, Command::SaveProvider { provider }).await;
    }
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
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: PermissionMode::Ask,
        },
    )
    .await;

    // Without a generation model the tool suggests handing the work over.
    let (results, _) = turn(&app, &mut events, &id).await;
    let ToolResult::Text { text } = &results[0].0 else {
        panic!("{results:?}")
    };
    assert!(text.contains("delegate") && !results[0].1, "{text}");
    assert!(venice.image_requests().is_empty());

    let settings = GenerationSettings {
        provider_id: Some("venice".into()),
        model: Some("flux-dev".into()),
        venice_safe_mode: None,
    };
    ok(
        &app,
        Command::SetGenerationSettings {
            settings: settings.clone(),
        },
    )
    .await;
    let ResponseData::GenerationSettings { settings: saved } =
        ok(&app, Command::GetGenerationSettings).await
    else {
        panic!()
    };
    assert_eq!(saved, settings);

    let (results, asked) = turn(&app, &mut events, &id).await;
    // Two images in the session's data, typed for the grid.
    let ToolResult::Images { images, .. } = &results[0].0 else {
        panic!("{results:?}")
    };
    assert_eq!(images.len(), 2);
    for image in images {
        assert_eq!(
            (image.model.as_str(), image.provider_id.as_str()),
            ("flux-dev", "venice")
        );
        assert_eq!(
            (image.width, image.height, image.format.as_str()),
            (1024, 576, "png")
        );
        assert_eq!(image.cost_usd, None, "the fake Venice gives no price");
        let path = std::path::Path::new(&image.path);
        assert!(path.starts_with(data.path().join("images").join(&id)));
        assert!(std::fs::read(path).unwrap().starts_with(b"\x89PNG"));
    }
    let requests = venice.image_requests();
    assert_eq!(
        requests[0],
        json!({ "model": "flux-dev", "prompt": "a lighthouse", "variants": 2, "format": "png", "aspect_ratio": "16:9", "safe_mode": true })
    );
    // Venice's safe mode is sent even at its default, shown in the request, and a blurred
    // answer is marked.
    let ToolResult::Images { images, request } = &results[0].0 else {
        panic!()
    };
    assert!(images.iter().all(|i| i.blurred));
    let request = request.as_ref().unwrap();
    assert!(request.url.ends_with("/image/generate"));
    assert!(
        request.body.contains("\"safe_mode\": true"),
        "{}",
        request.body
    );
    // A paid request is asked for; into the project only as an edit the user allows.
    use PermissionKind::{Edit, Tool};
    assert_eq!(asked, [Tool, Tool, Edit, Tool]);
    let ToolResult::Images { images, .. } = &results[1].0 else {
        panic!("{results:?}")
    };
    assert!(std::path::Path::new(&images[0].path).starts_with(project.path().join("art")));
    assert_eq!(
        (requests[1]["width"].clone(), requests[1]["height"].clone()),
        (json!(1024), json!(1024))
    );
    // Never outside it.
    assert!(results[2].1);
    assert_eq!(venice.image_requests().len(), 2);

    // Accepting edits does not accept spending: the paid request still asks.
    agent.push(call("g4", json!({ "prompt": "a boat", "folder": "art" })));
    agent.push(Reply::text("Done."));
    ok(
        &app,
        Command::SetPermissionMode {
            session_id: id.clone(),
            mode: PermissionMode::AcceptEdits,
        },
    )
    .await;
    ok(
        &app,
        Command::SetGenerationSettings {
            settings: GenerationSettings {
                venice_safe_mode: Some(false),
                ..settings
            },
        },
    )
    .await;
    let (results, asked) = turn(&app, &mut events, &id).await;
    assert_eq!(asked, [Tool]);
    assert_eq!(venice.image_requests()[2]["safe_mode"], false);
    let ToolResult::Images { images, .. } = &results[0].0 else {
        panic!("{results:?}")
    };
    assert!(!images[0].blurred);

    // Each generation is counted in the session on its own row, its cost unknown, not zero.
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
    let row = report
        .by_purpose
        .iter()
        .find(|g| g.key == "image generation")
        .expect("an image generation row");
    assert_eq!(
        (row.totals.requests, row.totals.unknown_cost_requests),
        (3, 3)
    );
    assert_eq!(row.totals.cost_usd, 0.0);
}
