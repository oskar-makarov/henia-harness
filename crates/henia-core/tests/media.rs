use base64::Engine;
use henia_core::{data::DataDir, App};
use henia_protocol::{Command, ResponseData};

#[tokio::test]
async fn image_reads_require_a_session_attachment_or_a_recorded_result() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().into(),
        portable: true,
    })
    .unwrap();
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: project.path().display().to_string(),
            agent_id: None,
        })
        .await
        .unwrap()
    else {
        panic!("session");
    };
    let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
    let data = base64::engine::general_purpose::STANDARD.encode(png);
    let ResponseData::Attachment { path } = app
        .handle(Command::SaveAttachment {
            session_id: session.info.id.clone(),
            name: "test.png".into(),
            data,
        })
        .await
        .unwrap()
    else {
        panic!("attachment")
    };
    let ResponseData::ImageData { data_url } = app
        .handle(Command::ReadImage {
            session_id: session.info.id.clone(),
            path,
        })
        .await
        .unwrap()
    else {
        panic!("image")
    };
    assert!(data_url.starts_with("data:image/png;base64,"));
    let outside = project.path().join("not-shared.png");
    std::fs::write(&outside, png).unwrap();
    assert!(app
        .handle(Command::ReadImage {
            session_id: session.info.id.clone(),
            path: outside.display().to_string()
        })
        .await
        .is_err());
    assert!(henia_core::network::network_may(&Command::ReadImage {
        session_id: "s".into(),
        path: "p".into()
    }));
    let video = project.path().join("output.mp4");
    let bytes = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom";
    std::fs::write(&video, bytes).unwrap();
    let read = |session_id: String, path: String| Command::ReadMedia {
        session_id,
        path,
        offset: 0,
        length: 262144,
    };
    let id = session.info.id.clone();
    let ResponseData::MediaData {
        data,
        mime,
        total_size,
    } = app
        .handle(read(id.clone(), video.display().to_string()))
        .await
        .unwrap()
    else {
        panic!("video");
    };
    assert_eq!(mime, "video/mp4");
    assert_eq!(total_size, bytes.len() as u64);
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap(),
        bytes
    );
    assert!(matches!(
        app.handle(read(id.clone(), "./output.mp4".into()))
            .await
            .unwrap(),
        ResponseData::MediaData { .. }
    ));
    let doc = project.path().join("notes.md");
    std::fs::write(&doc, "# Read me").unwrap();
    let ResponseData::MediaData { data, mime, .. } = app
        .handle(read(id.clone(), "notes.md".into()))
        .await
        .unwrap()
    else {
        panic!("document");
    };
    assert_eq!(mime, "text/markdown");
    assert_eq!(
        base64::engine::general_purpose::STANDARD
            .decode(data)
            .unwrap(),
        b"# Read me"
    );
    std::fs::write(project.path().join(".env"), "TOKEN=private").unwrap();
    assert!(app.handle(read(id.clone(), ".env".into())).await.is_err());
    std::fs::create_dir(project.path().join(".git")).unwrap();
    std::fs::write(project.path().join(".git/config"), "private").unwrap();
    assert!(app
        .handle(read(id.clone(), ".git/config".into()))
        .await
        .is_err());
    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("private.mp4");
    std::fs::write(&secret, bytes).unwrap();
    let traversal = format!(
        "../{}/private.mp4",
        outside.path().file_name().unwrap().to_string_lossy()
    );
    assert!(app.handle(read(id.clone(), traversal)).await.is_err());
    assert!(app
        .handle(read(id.clone(), secret.display().to_string()))
        .await
        .is_err());
    assert!(app
        .handle(read("missing-session".into(), video.display().to_string()))
        .await
        .is_err());
    assert!(henia_core::network::network_may(&read(
        id,
        video.display().to_string()
    )));
    app.close().await;
}

#[tokio::test]
async fn media_bytes_cross_the_real_websocket_in_bounded_messages() {
    use futures_util::{SinkExt, StreamExt};
    use henia_protocol::{ClientMessage, ServerMessage};
    use tokio_tungstenite::{connect_async, tungstenite::Message};
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().into(),
        portable: true,
    })
    .unwrap();
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            agent_id: None,
            project_path: project.path().display().to_string(),
        })
        .await
        .unwrap()
    else {
        panic!("session");
    };
    let mut bytes = b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom".to_vec();
    bytes.resize(262144 + 17, 42);
    std::fs::write(project.path().join("clip.mp4"), &bytes).unwrap();
    let server = henia_core::server::start(app.clone(), 0).await.unwrap();
    let (mut socket, _) = connect_async(format!("ws://{}/ws?token={}", server.addr, server.token))
        .await
        .unwrap();
    let mut got = Vec::new();
    for (id, offset) in [(1, 0), (2, 262144)] {
        socket
            .send(Message::Text(
                serde_json::to_string(&ClientMessage {
                    id,
                    command: Command::ReadMedia {
                        session_id: session.info.id.clone(),
                        path: "clip.mp4".into(),
                        offset,
                        length: 262144,
                    },
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        loop {
            let message = tokio::time::timeout(std::time::Duration::from_secs(10), socket.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            let Message::Text(text) = message else {
                continue;
            };
            if let ServerMessage::Response {
                id: response_id,
                result,
                error,
            } = serde_json::from_str(&text).unwrap()
            {
                assert_eq!(response_id, id);
                assert!(error.is_none());
                assert!(text.len() < 351000);
                let Some(ResponseData::MediaData {
                    data,
                    mime,
                    total_size,
                }) = result
                else {
                    panic!("media");
                };
                assert_eq!(mime, "video/mp4");
                assert_eq!(total_size, bytes.len() as u64);
                got.extend(
                    base64::engine::general_purpose::STANDARD
                        .decode(data)
                        .unwrap(),
                );
                break;
            }
        }
    }
    assert_eq!(got, bytes);
    socket.close(None).await.unwrap();
    app.close().await;
}
