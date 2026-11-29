//! The WebSocket server: token check, hello, commands and events.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use henia_core::data::DataDir;
use henia_core::{server, App};
use henia_protocol::{
    ClientMessage, Command, Event, ResponseData, ServerMessage, PROTOCOL_VERSION,
};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn next(socket: &mut Socket) -> ServerMessage {
    loop {
        let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("timed out")
            .expect("socket closed")
            .expect("socket error");
        if let Message::Text(text) = message {
            return serde_json::from_str(&text).expect("valid server message");
        }
    }
}

async fn send(socket: &mut Socket, id: u32, command: Command) {
    let json = serde_json::to_string(&ClientMessage { id, command }).unwrap();
    socket.send(Message::Text(json.into())).await.unwrap();
}

/// Reads until the response with `id`, collecting events on the way.
async fn response(
    socket: &mut Socket,
    id: u32,
    events: &mut Vec<Event>,
) -> Result<ResponseData, String> {
    loop {
        match next(socket).await {
            ServerMessage::Response {
                id: got,
                result,
                error,
            } if got == id => return result.ok_or(error.unwrap_or_default()),
            ServerMessage::Event { event, .. } => events.push(*event),
            _ => {}
        }
    }
}

#[tokio::test]
async fn serves_commands_over_websocket() {
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let server = server::start(app, 0).await.unwrap();
    assert!(server.addr.ip().is_loopback());
    assert!(server.token.len() >= 32);
    let url = format!("ws://{}/ws", server.addr);

    // Without the token, or with a wrong one, there is no connection.
    assert!(connect_async(url.clone()).await.is_err());
    assert!(connect_async(format!("{url}?token=wrong")).await.is_err());

    let with_token = format!("{url}?token={}", server.token);
    let (mut socket, _) = connect_async(with_token.clone()).await.unwrap();
    let ServerMessage::Hello {
        protocol_version, ..
    } = next(&mut socket).await
    else {
        panic!("the first message is a hello")
    };
    assert_eq!(protocol_version, PROTOCOL_VERSION);

    let mut events = Vec::new();
    let project_path = project.path().to_string_lossy().into_owned();
    send(
        &mut socket,
        2,
        Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            agent_id: None,
            project_path,
        },
    )
    .await;
    let Ok(ResponseData::Session { session }) = response(&mut socket, 2, &mut events).await else {
        panic!("expected a session")
    };
    let session_id = session.info.id;

    // Errors come back as messages, and malformed input does not close the connection.
    send(
        &mut socket,
        3,
        Command::GetSession {
            session_id: "missing".into(),
        },
    )
    .await;
    assert!(response(&mut socket, 3, &mut events)
        .await
        .unwrap_err()
        .contains("does not exist"));
    socket.send(Message::Text("not json".into())).await.unwrap();
    assert!(response(&mut socket, 0, &mut events)
        .await
        .unwrap_err()
        .contains("Cannot read"));

    send(&mut socket, 4, Command::ListSessions).await;
    let Ok(ResponseData::Sessions { sessions }) = response(&mut socket, 4, &mut events).await
    else {
        panic!("expected sessions")
    };
    assert_eq!(sessions.len(), 1);

    // Events reach every connected client.
    let (mut second, _) = connect_async(with_token).await.unwrap();
    next(&mut second).await;
    send(
        &mut socket,
        5,
        Command::SetPermissionMode {
            session_id: session_id.clone(),
            mode: henia_protocol::PermissionMode::Plan,
        },
    )
    .await;
    response(&mut socket, 5, &mut events).await.unwrap();
    let ServerMessage::Event {
        session_id: from,
        event,
    } = next(&mut second).await
    else {
        panic!("expected an event")
    };
    assert_eq!(from, session_id);
    assert!(
        matches!(*event, Event::SessionUpdated { session } if session.permission_mode == henia_protocol::PermissionMode::Plan)
    );

    // A client that connects later asks for the current state.
    send(&mut second, 1, Command::GetSession { session_id }).await;
    let Ok(ResponseData::Session { session }) = response(&mut second, 1, &mut Vec::new()).await
    else {
        panic!("expected a session")
    };
    assert_eq!(
        session.info.permission_mode,
        henia_protocol::PermissionMode::Plan
    );
}
