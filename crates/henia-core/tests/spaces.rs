//! The complete connection transport against a private test service and real Chrome.
use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        Path,
    },
    response::Html,
    routing::{get, post},
    Json, Router,
};
use futures_util::FutureExt;
use henia_core::{data::DataDir, App};
use henia_protocol::{Command, Event, ResponseData, Space, SpacePolicy};
use serde_json::json;
use std::panic::AssertUnwindSafe;
use std::time::Duration;

// The fake platform runs the real connection script with the Linux tools it uses on the
// server (`/usr/bin/python3`), so on Windows the key cannot be read. Run it on Linux.
#[cfg_attr(
    windows,
    ignore = "needs a Linux shell: the connection script runs /usr/bin/python3"
)]
#[tokio::test]
async fn browser_connection_loads_projects_history_and_attaches_the_same_terminal() {
    let data = tempfile::tempdir().unwrap();
    if std::env::var_os("CI").is_some() || henia_core::browser::find(data.path()).is_none() {
        eprintln!("skipped: real browser unavailable");
        return;
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let home = tempfile::tempdir().unwrap();
    let token_dir = home.path().join(".cache/henia-office");
    std::fs::create_dir_all(&token_dir).unwrap();
    std::fs::write(token_dir.join("connection-key"), "a".repeat(43)).unwrap();
    let home_path = home.path().to_owned();
    let connection_name = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let created_name = connection_name.clone();
    let terminal_name = connection_name.clone();
    let deleted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let deleted_project = deleted.clone();
    let connection_present = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let listed_connection = connection_present.clone();
    let listed_name = connection_name.clone();
    let created_connection = connection_present.clone();
    let removed_connection = connection_present.clone();
    let connection_attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let created_attempts = connection_attempts.clone();
    let rpc_mode = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(200));
    let rpc_status = rpc_mode.clone();
    let policy_denied = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rpc_policy = policy_denied.clone();
    let published_url = url.clone();
    let update_projects = std::sync::Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::<
        u64,
        String,
    >::new()));
    let listed_updates = update_projects.clone();
    let created_updates = update_projects.clone();
    let removed_updates = update_projects.clone();
    let next_update_id = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(100));
    let service = Router::new()
        .route("/", get(|| async { Html("<title>Test workspace</title>") }))
        .route("/rpc", post(move |headers: axum::http::HeaderMap, Json(body): Json<serde_json::Value>| { let status=rpc_status.clone();let policy=rpc_policy.clone(); async move {
            assert_eq!(headers["authorization"], format!("Bearer {}", "a".repeat(43)));
            if body["op"] == "runtime_info" { return (axum::http::StatusCode::OK, Json(json!({"result":{"api":1,"diagnostics":true,"version":env!("CARGO_PKG_VERSION")}}))); }
            if body["op"] == "set_policy" { return (if policy.load(std::sync::atomic::Ordering::SeqCst) {axum::http::StatusCode::FORBIDDEN} else {axum::http::StatusCode::OK}, Json(json!({"result":{"saved":true}}))); }
            let code=status.load(std::sync::atomic::Ordering::SeqCst);
            if code==502 {status.store(200,std::sync::atomic::Ordering::SeqCst);}
            (axum::http::StatusCode::from_u16(code).unwrap(), Json(json!({"result":{"running":true,"root":"/home/test","engines":[{"name":"claude","path":"/bin/claude","version":"test","kind":"cli"}]}})))
        } }))
        .route("/core", get(|headers: axum::http::HeaderMap, ws: WebSocketUpgrade| async move {
            assert!(headers["sec-websocket-protocol"].to_str().unwrap().contains(&format!("auth.{}", "a".repeat(43))));
            ws.protocols(["henia-office"]).on_upgrade(|mut socket| async move {
                let _ = socket.send(Message::Text("runtime hello".into())).await;
                while let Some(Ok(Message::Text(text))) = socket.recv().await {
                    let request: serde_json::Value = serde_json::from_str(&text).unwrap();
                    if request["command"]["type"] == "GetSession" {
                        let response = json!({"kind":"response","id":request["id"],"result":{"history":"x".repeat(18 << 20)}}).to_string();
                        socket.send(Message::Text(response.into())).await.unwrap();
                        continue;
                    }
                    let _ = socket.send(Message::Text(text)).await;
                }
            })
        }))
        .route("/health", get(|| async { Json(json!({"service":"henia-office","protected":true,"version":1})) }))
        .route("/api/stands", get(move || { let url=published_url.clone(); async move { Json(json!([{"cport":41871,"url":url}])) } }))
        .route("/api/projects", get(move || { let present=listed_connection.clone();let name=listed_name.clone();let updates=listed_updates.clone(); async move {
            let mut rows=vec![json!({"id":1,"name":"alpha","repo":"test/alpha"}),json!({"id":2,"name":"beta"})];
            if present.load(std::sync::atomic::Ordering::SeqCst) {rows.push(json!({"id":99,"name":name.lock().unwrap().clone()}));}
            rows.extend(updates.lock().unwrap().iter().map(|(id,name)| json!({"id":id,"name":name})));
            Json(json!(rows))
        } }).post(move |Json(body): Json<serde_json::Value>| { let name=created_name.clone();let present=created_connection.clone();let attempts=created_attempts.clone();let updates=created_updates.clone();let next=next_update_id.clone(); async move {
            let value=body["name"].as_str().unwrap();
            if value.starts_with("henia-update-") { let id=next.fetch_add(1,std::sync::atomic::Ordering::SeqCst); updates.lock().unwrap().insert(id,value.into()); return (axum::http::StatusCode::OK, Json(json!({"id":id,"name":value}))); }
            assert!(value.starts_with("henia-connect-"));
            attempts.fetch_add(1,std::sync::atomic::Ordering::SeqCst);
            *name.lock().unwrap()=value.into();present.store(true,std::sync::atomic::Ordering::SeqCst);(axum::http::StatusCode::OK, Json(json!({"id":99,"name":value})))
        } }))
        .route("/api/projects/{id}", axum::routing::delete(move |Path(id): Path<String>| { let deleted=deleted_project.clone();let present=removed_connection.clone();let updates=removed_updates.clone(); async move { if id != "99" { assert!(updates.lock().unwrap().remove(&id.parse::<u64>().unwrap()).is_some()); return Json(json!({"ok":true})); } assert_eq!(id,"99"); deleted.store(true,std::sync::atomic::Ordering::SeqCst);present.store(false,std::sync::atomic::Ordering::SeqCst);Json(json!({"ok":true})) } }))
        .route("/api/sessions", get(|| async { Json(json!([{"id":7,"project":"alpha","tool":"claude","title":"Existing conversation","cwd":"/projects/alpha","started":10,"last":20}])) }))
        .route("/api/sessions/{id}/events", get(|Path(id): Path<String>| async move { assert_eq!(id,"7"); Json(json!({"events":[{"id":1,"ts":20,"role":"assistant","kind":"text","text":"Existing answer"}]})) }))
        .route("/ws/term/{project}", get(move |Path(project): Path<String>, ws: WebSocketUpgrade| {
            let home=home_path.clone();let name=terminal_name.clone();async move {
            if project.starts_with("henia-connect-") {
                assert_eq!(project,*name.lock().unwrap());
                return ws.on_upgrade(move |mut socket| async move {
                    socket.send(Message::Binary(b"temporary shell $ ".to_vec().into())).await.unwrap();
                    if let Some(Ok(Message::Binary(command)))=socket.recv().await {
                        let command=String::from_utf8(command.to_vec()).unwrap();
                        let script=command.strip_prefix(" node -e '").unwrap().strip_suffix("'\r").unwrap().replace("'\\''", "'");
                        let output=tokio::process::Command::new("node").args(["-e",&script]).env("HOME",&home).env("USERPROFILE",&home).output().await.unwrap();
                        assert!(!output.stdout.is_empty());
                        let mut wrapped=Vec::new();
                        for line in output.stdout.chunks(80) { wrapped.extend_from_slice(b"\x1b[0m");wrapped.extend_from_slice(line);wrapped.extend_from_slice(b"\r\n"); }
                        socket.send(Message::Binary(wrapped.into())).await.unwrap();
                        while socket.recv().await.is_some() {}
                    }
                });
            }
            if project.starts_with("henia-update-") { return ws.on_upgrade(|mut socket| async move { let _ = socket.send(Message::Close(None)).await; }); }
            assert_eq!(project,"alpha");
            ws.on_upgrade(|mut socket| async move {
                let _ = socket.send(Message::Binary("existing terminal".as_bytes().to_vec().into())).await;
                while let Some(Ok(message)) = socket.recv().await {
                    if let Message::Binary(data) = message { let _ = socket.send(Message::Binary(data)).await; }
                }
            })
        }}));
    let server = tokio::spawn(async move { axum::serve(listener, service).await });
    let app = App::open(&DataDir {
        path: data.path().to_owned(),
        portable: true,
    })
    .unwrap();
    let mut events = app.subscribe();
    let ResponseData::Space { space } = app
        .handle(Command::SaveSpace {
            space: Space {
                id: String::new(),
                name: "Office".into(),
                url,
                adapter: "falcon_work".into(),
                projects: vec![],
                engines: vec![],
                connected: true,
                error: None,
                policy: SpacePolicy {
                    production_branch: Some("main".into()),
                    demo_branch: Some("demo".into()),
                    notes: "Bind previews to 0.0.0.0".into(),
                },
                runtime_url: None,
            },
        })
        .await
        .unwrap()
    else {
        panic!("expected profile")
    };
    let id = space.id;
    let result = async {
        assert!(
            !space.connected,
            "client input cannot mark a connection authenticated"
        );
        app.handle(Command::OpenSpace {
            space_id: id.clone(),
        })
        .await
        .unwrap();
        // A newly opened connection dialog must see a static page too, without
        // waiting for another navigation, repaint or user input.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            if tokio::time::timeout(Duration::from_millis(300), events.recv())
                .await
                .is_err()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "fixture page did not stop repainting"
            );
        }
        let mut dialog = app.subscribe();
        app.handle(Command::OpenSpace {
            space_id: id.clone(),
        })
        .await
        .unwrap();
        let captured = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let (
                    _,
                    Event::SpaceFrame {
                        space_id,
                        frame,
                        width,
                        height,
                    },
                ) = dialog.recv().await.unwrap()
                {
                    if space_id == id {
                        break (frame, width, height);
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(captured.0.starts_with("/9j/") && captured.1 > 0 && captured.2 > 0);
        let ResponseData::Space { space } = app
            .handle(Command::RefreshSpace {
                space_id: id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(space.projects.len(), 2);
        assert!(space.connected);
        assert_eq!(space.policy.demo_branch.as_deref(), Some("demo"));
        let ResponseData::Space { space: automatic } = app
            .handle(Command::ConnectSpaceRuntime {
                space_id: id.clone(),
                url: String::new(),
                token: String::new(),
            })
            .await
            .unwrap()
        else {
            panic!("expected automatic connection");
        };
        assert!(automatic.runtime_url.is_some());
        assert!(
            deleted.load(std::sync::atomic::Ordering::SeqCst),
            "the temporary project must be removed"
        );
        let before = connection_attempts.load(std::sync::atomic::Ordering::SeqCst);
        rpc_mode.store(502, std::sync::atomic::Ordering::SeqCst);
        app.handle(Command::RefreshSpace {
            space_id: id.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            connection_attempts.load(std::sync::atomic::Ordering::SeqCst),
            before + 1,
            "a stored web-platform connection did not recover once"
        );
        let before = connection_attempts.load(std::sync::atomic::Ordering::SeqCst);
        rpc_mode.store(403, std::sync::atomic::Ordering::SeqCst);
        assert!(app
            .handle(Command::RefreshSpace {
                space_id: id.clone()
            })
            .await
            .is_err());
        assert_eq!(
            connection_attempts.load(std::sync::atomic::Ordering::SeqCst),
            before,
            "an authentication refusal attempted service recovery"
        );
        rpc_mode.store(200, std::sync::atomic::Ordering::SeqCst);
        policy_denied.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(app
            .handle(Command::RefreshSpace {
                space_id: id.clone()
            })
            .await
            .is_err());
        assert_eq!(
            connection_attempts.load(std::sync::atomic::Ordering::SeqCst),
            before,
            "a policy refusal attempted service recovery"
        );
        policy_denied.store(false, std::sync::atomic::Ordering::SeqCst);
        deleted.store(false, std::sync::atomic::Ordering::SeqCst);
        std::fs::remove_file(token_dir.join("connection-key")).unwrap();
        let error = app
            .handle(Command::ConnectSpaceRuntime {
                space_id: id.clone(),
                url: String::new(),
                token: String::new(),
            })
            .await
            .unwrap_err();
        assert!(error.contains("bridge key could not be read"), "{error}");
        assert!(
            deleted.load(std::sync::atomic::Ordering::SeqCst),
            "a failed connection must remove its temporary project too"
        );
        std::fs::write(token_dir.join("connection-key"), "a".repeat(43)).unwrap();
        let error = app
            .handle(Command::ConnectSpaceRuntime {
                space_id: id.clone(),
                url: space.url.clone(),
                token: "cat /home/dev/.cache/henia-office/connection-key".into(),
            })
            .await
            .unwrap_err();
        assert!(error.contains("Copy only the key"));
        let ResponseData::Space { space: connected } = app
            .handle(Command::ConnectSpaceRuntime {
                space_id: id.clone(),
                url: space.url.clone(),
                token: format!(" \n{}\r\n", "a".repeat(43)),
            })
            .await
            .unwrap()
        else {
            panic!("expected runtime profile")
        };
        assert_eq!(connected.engines[0].executable, "/bin/claude");
        assert_eq!(connected.projects[0].path, "/home/test/projects/alpha");
        let ResponseData::Space { space: refreshed } = app
            .handle(Command::RefreshSpace {
                space_id: id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected refreshed runtime profile")
        };
        assert_eq!(
            refreshed.projects[0].path, "/home/test/projects/alpha",
            "refresh must not replace an absolute runtime path with ~/projects"
        );
        assert!(!serde_json::to_string(&connected)
            .unwrap()
            .contains(&"a".repeat(43)));
        let connection = uuid::Uuid::new_v4().to_string();
        app.handle(Command::OpenSpaceRuntime {
            space_id: id.clone(),
            connection_id: connection.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            runtime_message(&mut events, &id, &connection).await,
            "runtime hello"
        );
        let request = json!({"id":17,"command":{"type":"ListSessions"}}).to_string();
        app.handle(Command::SpaceCoreSend {
            space_id: id.clone(),
            connection_id: connection.clone(),
            data: request.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            runtime_message(&mut events, &id, &connection).await,
            request
        );
        // A real Chrome binding must carry a history response larger than its old
        // 16 MiB CDP frame limit, then continue handling commands on the same socket.
        Box::pin(app.handle(Command::SpaceCoreSend {
            space_id: id.clone(),
            connection_id: connection.clone(),
            data: json!({"id":18,"command":{"type":"GetSession","session_id":"large-history-fixture"}}).to_string(),
        })).await.unwrap();
        let large = runtime_message(&mut events, &id, &connection).await;
        assert!(large.len() > 18 << 20);
        let large: serde_json::Value = serde_json::from_str(&large).unwrap();
        assert_eq!(large["result"]["history"].as_str().unwrap().len(), 18 << 20);
        Box::pin(app.handle(Command::SpaceCoreSend {
            space_id: id.clone(),
            connection_id: connection.clone(),
            data: request.clone(),
        }))
        .await
        .unwrap();
        assert_eq!(
            runtime_message(&mut events, &id, &connection).await,
            request
        );
        assert!(app
            .handle(Command::SpaceCoreSend {
                space_id: id.clone(),
                connection_id: uuid::Uuid::new_v4().to_string(),
                data: request.clone()
            })
            .await
            .is_err());
        assert!(app
            .handle(Command::SpaceCoreSend {
                space_id: id.clone(),
                connection_id: connection.clone(),
                data: "not protocol JSON".into()
            })
            .await
            .is_err());

        // Reopen and open concurrently through CDP; neither may replace the first socket.
        let second = uuid::Uuid::new_v4().to_string();
        let (first_open, second_open) = tokio::join!(
            app.handle(Command::OpenSpaceRuntime {
                space_id: id.clone(),
                connection_id: connection.clone(),
            }),
            app.handle(Command::OpenSpaceRuntime {
                space_id: id.clone(),
                connection_id: second.clone(),
            })
        );
        first_open.unwrap();
        second_open.unwrap();
        assert_eq!(
            runtime_message(&mut events, &id, &second).await,
            "runtime hello"
        );
        for cid in [&connection, &second] {
            app.handle(Command::SpaceCoreSend {
                space_id: id.clone(),
                connection_id: cid.clone(),
                data: request.clone(),
            })
            .await
            .unwrap();
            assert_eq!(runtime_message(&mut events, &id, cid).await, request);
        }
        app.handle(Command::CloseSpaceRuntime {
            space_id: id.clone(),
            connection_id: second,
        })
        .await
        .unwrap();
        app.handle(Command::SpaceCoreSend {
            space_id: id.clone(),
            connection_id: connection.clone(),
            data: request.clone(),
        })
        .await
        .unwrap();
        assert_eq!(
            runtime_message(&mut events, &id, &connection).await,
            request
        );
        app.handle(Command::CloseSpaceRuntime {
            space_id: id.clone(),
            connection_id: connection,
        })
        .await
        .unwrap();
        let ResponseData::SpaceSessions { sessions } = app
            .handle(Command::ListSpaceSessions {
                space_id: id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(sessions[0].title, "Existing conversation");
        let ResponseData::SpaceSessionEvents { events: history } = app
            .handle(Command::GetSpaceSessionEvents {
                space_id: id.clone(),
                remote_id: "7".into(),
                after: 0,
            })
            .await
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(history[0].text, "Existing answer");
        assert!(app
            .handle(Command::GetSpaceSessionEvents {
                space_id: id.clone(),
                remote_id: "../projects".into(),
                after: 0
            })
            .await
            .is_err());
        app.handle(Command::OpenSpaceTerminal {
            space_id: id.clone(),
            project_id: "1".into(),
        })
        .await
        .unwrap();
        app.handle(Command::WriteSpaceTerminal {
            space_id: id.clone(),
            project_id: "1".into(),
            data: "typed".into(),
        })
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok((
                    _,
                    Event::SpaceTerminalData {
                        space_id,
                        project_id,
                        data,
                    },
                )) = events.recv().await
                {
                    if space_id == id && project_id == "1" && data == "typed" {
                        break;
                    }
                }
            }
        })
        .await
        .unwrap();
        assert!(app
            .handle(Command::WriteSpaceTerminal {
                space_id: id.clone(),
                project_id: "other".into(),
                data: "forbidden".into()
            })
            .await
            .is_err());
        let ResponseData::Sessions { sessions } = app.handle(Command::ListSessions).await.unwrap()
        else {
            panic!()
        };
        assert!(
            sessions.is_empty(),
            "attaching a terminal must not create local CLI conversations"
        );
    };
    // Close this test's profile even if an assertion or request fails.
    let outcome = AssertUnwindSafe(result).catch_unwind().await;
    for attempt in 0..300 {
        let ResponseData::SpaceRuntimeUpdate { update } = app
            .handle(Command::GetSpaceRuntimeUpdate {
                space_id: id.clone(),
            })
            .await
            .unwrap()
        else {
            panic!("expected update status");
        };
        if update.state != henia_protocol::SpaceRuntimeUpdateState::Checking {
            break;
        }
        assert!(
            attempt < 299,
            "the fixture update job did not finish cleanup"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    app.handle(Command::DeleteSpace { space_id: id })
        .await
        .unwrap();
    assert!(
        update_projects.lock().unwrap().is_empty(),
        "only the fixture update projects are cleaned up"
    );
    server.abort();
    if let Err(panic) = outcome {
        std::panic::resume_unwind(panic);
    }
}

async fn runtime_message(
    events: &mut tokio::sync::broadcast::Receiver<(String, Event)>,
    id: &str,
    connection: &str,
) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Ok((
                _,
                Event::SpaceCoreMessage {
                    space_id,
                    connection_id,
                    data,
                },
            )) = events.recv().await
            {
                if space_id == id && connection_id == connection {
                    return data;
                }
            }
        }
    })
    .await
    .expect("runtime event")
}
