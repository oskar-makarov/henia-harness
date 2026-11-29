//! The hardware tools against this computer's real devices and programs: its serial
//! ports, its camera, mDNS on its network, and toolchains installed on PATH. Ignored by
//! default (they need the devices and change nothing else); run on a machine with them:
//!
//!   cargo test -p henia-core --test hardware_real -- --ignored --nocapture
//!
//! A camera shot is taken once, checked for its size and deleted unseen.

use std::time::Duration;

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{
    Command, Event, PermissionDecision, ProviderInput, ProviderKind, ResponseData, RunTarget,
    ToolResult,
};
use henia_provider::mock::{MockServer, Reply};
use serde_json::json;

fn call(id: &str, name: &str, arguments: serde_json::Value) -> Reply {
    Reply::tool_calls(&[(id, name, &arguments.to_string())])
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs this computer's devices"]
async fn real_devices_of_this_computer() {
    // A device on the network, announced like an ESPHome node would be.
    let daemon = mdns_sd::ServiceDaemon::new().unwrap();
    let host_ip = local_ip();
    let service = mdns_sd::ServiceInfo::new(
        "_http._tcp.local.",
        "henia-check",
        "henia-check.local.",
        host_ip.as_str(),
        8123,
        &[("board", "esp32dev"), ("model", "Henia check")][..],
    )
    .unwrap();
    daemon.register(service).unwrap();

    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let agent = MockServer::start(vec![
        call("r1", "serial", json!({ "action": "list" })),
        call("r2", "firmware", json!({ "action": "detect" })),
        call("r3", "firmware", json!({ "action": "boards", "toolchain": "platformio" })),
        call("r4", "firmware", json!({ "action": "boards", "toolchain": "mpremote" })),
        call("r5", "camera", json!({ "action": "list" })),
        call("r6", "camera", json!({ "action": "capture", "crop": { "x": 0.25, "y": 0.25, "width": 0.5, "height": 0.5 } })),
        call("r7", "devices", json!({ "action": "discover", "services": ["_http._tcp"], "seconds": 4 })),
        call("r8", "simulator", json!({ "action": "detect" })),
        Reply::text("Done."),
    ])
    .await;
    app.handle(Command::SaveProvider {
        provider: ProviderInput {
            id: Some("main".into()),
            name: "main".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url: agent.url.clone(),
            api_key: None,
            role: Default::default(),
        },
    })
    .await
    .unwrap();
    let Ok(ResponseData::Session { session }) = app
        .handle(Command::CreateSession {
            group_id: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "main".into(),
                model: "m".into(),
            }),
        })
        .await
    else {
        panic!()
    };
    let id = session.info.id;
    let mut events = app.subscribe();
    app.handle(Command::SendMessage {
        session_id: id.clone(),
        text: "Look at the hardware".into(),
        delivery: None,
    })
    .await
    .unwrap();
    let mut results = Vec::new();
    loop {
        let (sid, event) = tokio::time::timeout(Duration::from_secs(180), events.recv())
            .await
            .expect("timed out")
            .unwrap();
        match event {
            Event::PermissionRequested { request } if sid == id => {
                println!(
                    "asked: {:?} {}",
                    request.kind,
                    request.command.clone().unwrap_or_default()
                );
                app.handle(Command::ResolvePermission {
                    session_id: id.clone(),
                    request_id: request.request_id,
                    decision: PermissionDecision::AllowOnce,
                })
                .await
                .unwrap();
            }
            Event::ToolCallFinished {
                result, is_error, ..
            } if sid == id => results.push((result, is_error)),
            Event::TurnFinished { .. } if sid == id => break,
            _ => {}
        }
    }
    let _ = daemon.shutdown();
    for (i, (result, is_error)) in results.iter().enumerate() {
        let text = match result {
            ToolResult::Capture { camera, shots } => format!("{camera}: {shots:?}"),
            other => henia_core::agent::tool_result_text(other),
        };
        println!("---- r{} (error: {is_error})\n{text}", i + 1);
    }
    assert_eq!(results.len(), 8);
    for (result, is_error) in &results[..5] {
        assert!(!is_error, "{result:?}");
    }
    match &results[5] {
        (ToolResult::Capture { shots, .. }, false) => {
            let shot = &shots[0];
            assert!(shot.width > 100 && shot.height > 100, "{shot:?}");
            // Checked by size only, never opened, then deleted.
            std::fs::remove_file(&shot.path).unwrap();
        }
        (ToolResult::Text { text }, true) => println!("no camera shot: {text}"),
        other => panic!("{other:?}"),
    }
    match &results[6] {
        (ToolResult::Text { text }, false) => assert!(text.contains("henia-check"), "{text}"),
        other => panic!("{other:?}"),
    }
}

/// This computer's address on its network, for the announced service.
fn local_ip() -> String {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
    socket.connect("192.0.2.1:9").unwrap();
    socket.local_addr().unwrap().ip().to_string()
}
