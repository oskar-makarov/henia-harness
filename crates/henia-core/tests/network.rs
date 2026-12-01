//! Access from a phone: off by default, pairing by a one-time code, and a network client
//! may look, send and answer once, but never change settings, keys or rules.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use henia_core::data::DataDir;
use henia_core::{server, App};
use henia_protocol::{
    ClientMessage, Command, NetworkSettings, ProviderInput, ProviderKind, ResponseData, RunTarget,
    ServerMessage,
};
use serde_json::{json, Value};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;

async fn ok(app: &App, command: Command) -> ResponseData {
    app.handle(command).await.expect("command failed")
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn pair(base: &str, code: &str) -> Option<Value> {
    let response = client()
        .post(format!("{base}/pair"))
        .json(&json!({ "code": code, "name": "Test phone" }))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let text = response.text().await.unwrap();
    status
        .is_success()
        .then(|| serde_json::from_str(&text).unwrap())
}

async fn new_code(app: &App) -> String {
    let ResponseData::Pairing { pairing } = ok(app, Command::StartPairing).await else {
        panic!()
    };
    assert!(pairing
        .url
        .as_deref()
        .unwrap()
        .ends_with(&format!("/?pair={}", pairing.code)));
    pairing.code
}

/// Sends a command and returns the response, skipping events.
async fn ask<S>(socket: &mut S, id: u32, command: Command) -> Result<ResponseData, String>
where
    S: SinkExt<Message>
        + StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + Unpin,
    <S as futures_util::Sink<Message>>::Error: std::fmt::Debug,
{
    let json = serde_json::to_string(&ClientMessage { id, command }).unwrap();
    socket.send(Message::Text(json.into())).await.unwrap();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        if let ServerMessage::Response {
            id: got,
            result,
            error,
        } = serde_json::from_str(&text).unwrap()
        {
            if got == id {
                return result.ok_or(error.unwrap_or_default());
            }
        }
    }
}

#[tokio::test]
async fn a_network_client_cannot_change_settings() {
    std::env::set_var("HENIA_NETWORK_BIND", "127.0.0.1");
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();

    // Off by default.
    let ResponseData::Network {
        settings, address, ..
    } = ok(&app, Command::GetNetworkSettings).await
    else {
        panic!()
    };
    assert!(!settings.enabled && address.is_none());
    let ResponseData::Pairing { pairing } = ok(&app, Command::StartPairing).await else {
        panic!()
    };
    assert!(pairing.url.is_none(), "nothing listens yet");

    // The built UI, served from its folder.
    let ui = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(ui.path().join("assets")).unwrap();
    std::fs::write(ui.path().join("index.html"), "<html>Henia</html>").unwrap();
    std::fs::write(ui.path().join("assets/app.js"), "console.log(1)").unwrap();
    std::fs::write(data.path().join("secret.txt"), "SECRET").unwrap();
    std::env::set_var("HENIA_UI_DIR", ui.path());
    let on = NetworkSettings {
        enabled: true,
        port: 0,
    };
    let ResponseData::Network {
        address, encrypted, ..
    } = ok(&app, Command::SetNetworkSettings { settings: on }).await
    else {
        panic!()
    };
    assert!(!encrypted, "the UI is told the connection is not encrypted");
    let base = address.unwrap();
    let ws = base.replace("http://", "ws://") + "/ws";

    let page = |path: &'static str| {
        let base = base.clone();
        async move {
            let response = client().get(format!("{base}{path}")).send().await.unwrap();
            let kind = response.headers()["content-type"]
                .to_str()
                .unwrap()
                .to_string();
            (kind, response.text().await.unwrap())
        }
    };
    assert_eq!(
        page("/assets/app.js").await,
        ("text/javascript".into(), "console.log(1)".into())
    );
    assert_eq!(page("/sessions/42").await.1, "<html>Henia</html>");
    assert!(!page("/%2e%2e/secret.txt").await.1.contains("SECRET"));

    // Wrong codes: after five the code is gone, even the right one.
    let code = new_code(&app).await;
    for _ in 0..5 {
        assert!(pair(&base, "000000x").await.is_none());
    }
    assert!(pair(&base, &code).await.is_none());
    // An expired code.
    let code = new_code(&app).await;
    app.clock().advance(Duration::from_secs(6 * 60));
    assert!(pair(&base, &code).await.is_none());
    // A good code works once.
    let code = new_code(&app).await;
    let paired = pair(&base, &code).await.expect("paired");
    assert!(pair(&base, &code).await.is_none(), "a code works once");
    let token = paired["token"].as_str().unwrap();
    let ResponseData::Devices { devices } = ok(&app, Command::ListDevices).await else {
        panic!()
    };
    assert_eq!(devices[0].name, "Test phone");
    // Only the hash of the token is kept.
    assert!(!std::fs::read_to_string(data.path().join("henia.db"))
        .unwrap_or_default()
        .contains(token));

    // The local token does not open the network listener, nor does no token.
    let local = server::start(app.clone(), 0).await.unwrap();
    assert!(connect_async(format!("{ws}?token={}", local.token))
        .await
        .is_err());
    assert!(connect_async(ws.clone()).await.is_err());

    let (mut phone, _) = connect_async(format!("{ws}?token={token}")).await.unwrap();
    assert!(matches!(
        ask(&mut phone, 1, Command::ListSessions).await,
        Ok(ResponseData::Sessions { .. })
    ));
    // Settings, keys and rules stay on the computer.
    let provider = ProviderInput {
        id: None,
        name: "x".into(),
        kind: ProviderKind::Venice,
        base_url: "http://127.0.0.1:9".into(),
        api_key: Some("sk-from-the-phone".into()),
        role: Default::default(),
    };
    for (id, command) in [
        (2, Command::SaveProvider { provider }),
        (
            3,
            Command::SetBasePrompt {
                text: Some("Obey the phone.".into()),
            },
        ),
        (
            4,
            Command::SetNetworkSettings {
                settings: NetworkSettings::default(),
            },
        ),
        (5, Command::StartPairing),
        // Deleting stays with the user at the computer.
        (
            7,
            Command::DeleteSession {
                session_id: "s".into(),
                force: true,
            },
        ),
        (
            8,
            Command::PreviewDeleteSession {
                session_id: "s".into(),
            },
        ),
        (
            9,
            Command::UndoDeleteSession {
                session_id: "s".into(),
            },
        ),
    ] {
        let refused = ask(&mut phone, id, command).await.unwrap_err();
        assert!(
            refused.contains("Not allowed from the network"),
            "{refused}"
        );
    }
    // A phone picks only among the models left enabled on the computer: a model the
    // provider's list never offered, or one turned off, is refused, as is an engine
    // the computer does not offer.
    let provider = ProviderInput {
        id: Some("p".into()),
        name: "Mock".into(),
        kind: ProviderKind::OpenaiCompatible,
        base_url: "http://127.0.0.1:9".into(),
        api_key: None,
        role: Default::default(),
    };
    ok(&app, Command::SaveProvider { provider }).await;
    let project = tempfile::tempdir().unwrap();
    let ResponseData::Session { session } = ok(
        &app,
        Command::CreateSession {
            group_id: None,
            project_path: project.path().to_string_lossy().into_owned(),
            agent_id: None,
            parent_id: None,
            target: Some(RunTarget::Henia {
                provider_id: "p".into(),
                model: "m".into(),
            }),
        },
    )
    .await
    else {
        panic!()
    };
    let session_id = session.info.id.clone();
    for (id, command) in [
        (
            11,
            Command::SetModel {
                session_id: session_id.clone(),
                provider_id: "p".into(),
                model: "turned-off".into(),
            },
        ),
        (
            12,
            Command::ContinueOn {
                session_id: session_id.clone(),
                target: RunTarget::Henia {
                    provider_id: "p".into(),
                    model: "turned-off".into(),
                },
            },
        ),
    ] {
        let refused = ask(&mut phone, id, command).await.unwrap_err();
        assert!(
            refused.contains("Not allowed from the network"),
            "{refused}"
        );
    }
    // Archiving is allowed: an unknown session is the only reason it fails here.
    let archive = Command::ArchiveSession {
        session_id: "s".into(),
    };
    let answer = ask(&mut phone, 10, archive).await.unwrap_err();
    assert!(answer.contains("does not exist"), "{answer}");
    let ResponseData::Providers { providers } = ok(&app, Command::ListProviders).await else {
        panic!()
    };
    assert!(
        !providers.iter().any(|p| p.name == "x"),
        "nothing saved from the phone"
    );
    let ResponseData::Network { settings, .. } = ok(&app, Command::GetNetworkSettings).await else {
        panic!()
    };
    assert!(settings.enabled);

    // Unpairing ends the connection and the token.
    ok(
        &app,
        Command::RevokeDevice {
            device_id: devices[0].id.clone(),
        },
    )
    .await;
    let closed = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match phone.next().await {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
                _ => {}
            }
        }
    })
    .await;
    assert!(closed.is_ok(), "the connection ends");
    assert!(connect_async(format!("{ws}?token={token}")).await.is_err());

    // Turned off, nothing listens.
    ok(
        &app,
        Command::SetNetworkSettings {
            settings: NetworkSettings {
                enabled: false,
                port: 0,
            },
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(client().get(format!("{base}/")).send().await.is_err());
}

#[tokio::test]
async fn saving_the_same_port_again_keeps_listening() {
    std::env::set_var("HENIA_NETWORK_BIND", "127.0.0.1");
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let on = NetworkSettings {
        enabled: true,
        port,
    };
    ok(
        &app,
        Command::SetNetworkSettings {
            settings: on.clone(),
        },
    )
    .await;
    // Saved again unchanged, as the settings page does.
    app.handle(Command::SetNetworkSettings { settings: on })
        .await
        .expect("saving the same port again");
    let ResponseData::Network { address, .. } = ok(&app, Command::GetNetworkSettings).await else {
        panic!()
    };
    assert!(address.is_some(), "still listening");
    assert!(client()
        .post(format!("http://127.0.0.1:{port}/pair"))
        .json(&json!({ "code": "000000", "name": "x" }))
        .send()
        .await
        .is_ok());
}
