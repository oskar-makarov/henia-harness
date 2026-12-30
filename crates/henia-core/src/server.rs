//! The local WebSocket server: `ws://127.0.0.1:<port>/ws?token=<token>`, JSON messages.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures_util::{SinkExt, Stream, StreamExt};
use henia_protocol::{ClientMessage, Command, Event, ServerMessage, PROTOCOL_VERSION};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc;

use crate::network::{device_stop, is_paired, network_may, same};
use crate::{new_id, App};

/// What a connection may do.
#[derive(Clone)]
pub(crate) enum Rights {
    /// A client on this computer with the local token: everything.
    Local,
    /// A paired device on the local network: looking, sending, answering permissions.
    Network { device_id: String },
    /// A phone paired for remote access, through the relay: the same rights as `Network`.
    /// `recovered` is true when it came in with its passkey recovery key.
    Remote { device_id: String, recovered: bool },
}

impl Rights {
    /// What ends this client's connections when its device is unpaired, or `None` when it
    /// is not paired (any more).
    fn device_stop(
        &self,
        shared: &crate::app::Shared,
    ) -> Option<tokio_util::sync::CancellationToken> {
        match self {
            Rights::Local => Some(tokio_util::sync::CancellationToken::new()),
            Rights::Network { device_id } => device_stop(shared, device_id),
            Rights::Remote { device_id, .. } => crate::remote::device_stop(shared, device_id),
        }
    }

    // Pairing is checked by serve before this per-command identity guard.
    fn command_may(&self, command: &Command) -> bool {
        match (self, command) {
            (Rights::Local, _) => true,
            (
                Rights::Remote { device_id: own, .. },
                Command::SetRemoteRecoveryKey { device_id, .. },
            ) => own == device_id,
            (_, Command::SetRemoteRecoveryKey { .. }) => false,
            // Only a phone that restored access forks its own device; a paired phone already
            // has one, and the computer itself pairs phones with a code instead.
            (
                Rights::Remote {
                    device_id: own,
                    recovered: true,
                },
                Command::ForkRemoteDevice { device_id, .. },
            ) => own == device_id,
            (_, Command::ForkRemoteDevice { .. }) => false,
            // Notifications need the installed app on https: remote access only.
            (Rights::Remote { .. }, Command::GetPushKey | Command::SetPushSubscription { .. }) => {
                true
            }
            (_, Command::GetPushKey | Command::SetPushSubscription { .. }) => false,
            _ => network_may(command),
        }
    }

    fn still_paired(&self, shared: &crate::app::Shared) -> bool {
        match self {
            Rights::Local => true,
            Rights::Network { device_id } => is_paired(shared, device_id),
            Rights::Remote { device_id, .. } => crate::remote::is_paired(shared, device_id),
        }
    }
}

#[derive(Default)]
struct PhoneChannels(HashMap<(String, String), String>);

impl PhoneChannels {
    fn rewrite(&mut self, command: &mut Command) -> Result<(), String> {
        let (space_id, connection_id, open) = match command {
            Command::OpenSpaceRuntime {
                space_id,
                connection_id,
            } => (space_id, connection_id, true),
            Command::SpaceCoreSend {
                space_id,
                connection_id,
                ..
            }
            | Command::CloseSpaceRuntime {
                space_id,
                connection_id,
            } => (space_id, connection_id, false),
            _ => return Ok(()),
        };
        let key = (space_id.clone(), connection_id.clone());
        if open && !self.0.contains_key(&key) {
            if self.0.len() >= 16 {
                return Err("Too many workspace channels.".into());
            }
            self.0.insert(key.clone(), uuid::Uuid::new_v4().to_string());
        }
        *connection_id = self
            .0
            .get(&key)
            .ok_or("This workspace channel belongs to another connection.")?
            .clone();
        Ok(())
    }

    fn close_all(&mut self) -> Vec<Command> {
        self.0
            .drain()
            .map(
                |((space_id, _), connection_id)| Command::CloseSpaceRuntime {
                    space_id,
                    connection_id,
                },
            )
            .collect()
    }

    fn event(&mut self, mut event: Event) -> Option<Event> {
        let closed = matches!(event, Event::SpaceCoreClosed { .. });
        let (space_id, connection_id) = match &mut event {
            Event::SpaceCoreMessage {
                space_id,
                connection_id,
                ..
            }
            | Event::SpaceCoreClosed {
                space_id,
                connection_id,
                ..
            } => (space_id, connection_id),
            Event::RemoteUpdated { .. }
            | Event::RemoteDeviceConnected { .. }
            | Event::AgentSignInUpdated { .. }
            | Event::SpaceFrame { .. }
            | Event::SpaceTerminalData { .. }
            | Event::SpaceTerminalClosed { .. } => return None,
            Event::SpaceRuntimeUpdateChanged { .. } => return None,
            _ => return Some(event),
        };
        let key = self.0.iter().find_map(|(key, internal)| {
            (key.0 == *space_id && internal.as_str() == connection_id.as_str()).then(|| key.clone())
        })?;
        *connection_id = key.1.clone();
        if closed {
            self.0.remove(&key);
        }
        Some(event)
    }
}

pub struct Server {
    pub addr: SocketAddr,
    /// Clients must present this token to connect.
    pub token: String,
}

#[derive(Clone)]
struct ServerState {
    app: Arc<App>,
    token: Arc<str>,
    diagnostic_slots: Arc<tokio::sync::Semaphore>,
}

/// Starts listening on the loopback interface. Port 0 picks a free port.
pub async fn start(app: Arc<App>, port: u16) -> Result<Server, String> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("Cannot listen on 127.0.0.1:{port}: {e}"))?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    // Two random UUIDs: 244 bits from the system generator.
    let token = new_id() + &new_id();
    let state = ServerState {
        app,
        token: token.as_str().into(),
        diagnostic_slots: Arc::new(tokio::sync::Semaphore::new(2)),
    };
    let router = Router::new()
        .route("/ws", get(upgrade))
        .route("/runtime-info", get(runtime_info))
        .route("/diagnostics", get(diagnostic_export))
        .with_state(state);
    tokio::spawn(async move {
        if let Err(error) = axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        {
            eprintln!("henia-core: server stopped: {error}");
        }
    });
    Ok(Server { addr, token })
}

/// The largest message from the window on this computer.
const MAX_MESSAGE: usize = 48 << 20;

fn internal_access(peer: SocketAddr, headers: &HeaderMap, token: &str) -> bool {
    peer.ip().is_loopback()
        && headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|h| h.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .is_some_and(|value| same(value, token))
}

async fn runtime_info(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !internal_access(peer, &headers, &state.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    private_json(
        serde_json::to_vec(
            &serde_json::json!({"api":1,"version":env!("CARGO_PKG_VERSION"),"diagnostics":true}),
        )
        .unwrap(),
    )
}

fn private_json(bytes: Vec<u8>) -> Response {
    (
        [
            (axum::http::header::CONTENT_TYPE, "application/json"),
            (axum::http::header::CACHE_CONTROL, "no-store"),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

async fn diagnostic_export(
    State(state): State<ServerState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if !internal_access(peer, &headers, &state.token) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Ok(permit) = state.diagnostic_slots.try_acquire_owned() else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let data = state.app.shared().data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        crate::support_diagnostics::export_office(&data)
    })
    .await
    {
        Ok(Ok(bytes)) if bytes.len() <= crate::support_diagnostics::MAX_BYTES => {
            private_json(bytes)
        }
        _ => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}

async fn upgrade(
    State(state): State<ServerState>,
    query: Result<Query<HashMap<String, String>>, axum::extract::rejection::QueryRejection>,
    upgrade: Result<WebSocketUpgrade, axum::extract::ws::rejection::WebSocketUpgradeRejection>,
) -> Response {
    let diagnostic_id = new_id();
    let diagnostics = state.app.shared().diagnostics.clone();
    let rejected = |response: Response, code| {
        let mut entry = diagnostics.observation("proxy", "request", Some(&diagnostic_id));
        entry.http_status = Some(response.status().as_u16());
        entry.state(code);
        response
    };
    let Query(query) = match query {
        Ok(value) => value,
        Err(error) => return rejected(error.into_response(), "identity"),
    };
    let upgrade = match upgrade {
        Ok(value) => value,
        Err(error) => return rejected(error.into_response(), "http_status"),
    };
    if !query.get("token").is_some_and(|t| same(t, &state.token)) {
        return rejected(
            StatusCode::UNAUTHORIZED.into_response(),
            "permission_denied",
        );
    }
    let trace = query
        .get("trace")
        .filter(|id| valid_trace_id(id))
        .cloned()
        .unwrap_or(diagnostic_id);
    let mut accepted = diagnostics.observation("proxy", "auth", Some(&trace));
    accepted.state("ok");
    let failed_diagnostics = diagnostics.clone();
    let failed_trace = trace.clone();
    // A message to support carries up to five images of 5 MB as base64, in one frame.
    let upgrade = upgrade
        .max_message_size(MAX_MESSAGE)
        .max_frame_size(MAX_MESSAGE);
    upgrade
        .on_failed_upgrade(move |_error| {
            let mut entry = failed_diagnostics.observation("proxy", "upgrade", Some(&failed_trace));
            entry.state("io");
        })
        .on_upgrade(move |socket| {
            let mut entry = diagnostics.observation("proxy", "upgrade", Some(&trace));
            entry.http_status = Some(101);
            entry.state("ok");
            connection_traced(
                socket,
                state.app,
                Rights::Local,
                tokio_util::sync::CancellationToken::new(),
                trace,
            )
        })
}

/// Serves one client until it leaves, `stop` fires, or its device is unpaired.
pub(crate) async fn connection(
    socket: WebSocket,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
) {
    connection_traced(socket, app, rights, stop, new_id()).await;
}

fn valid_trace_id(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|c| c.is_ascii_hexdigit())
        || value.len() == 36
            && value.bytes().enumerate().all(|(i, c)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    c == b'-'
                } else {
                    c.is_ascii_hexdigit()
                }
            })
}

// Только ограниченный prefix нашего serde output; тело ответа не разбирается повторно.
pub(crate) fn response_id(text: &str) -> Option<u32> {
    let rest = text.strip_prefix("{\"kind\":\"response\",\"id\":")?;
    numeric_prefix(rest)
}

fn numeric_prefix(rest: &str) -> Option<u32> {
    let end = rest.bytes().take(11).position(|c| c == b',')?;
    if end == 0 || end > 10 || !rest[..end].bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    rest[..end].parse().ok()
}

fn output_target(text: &str, connection: &str) -> Option<(String, u32)> {
    if let Some(id) = response_id(text) {
        return Some((connection.into(), id));
    }
    let rest = text.strip_prefix("{\"kind\":\"event\",\"session_id\":\"")?;
    let end = rest.bytes().take(33).position(|c| c == b'"')?;
    if !rest[..end].bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rest = rest
        .get(end..)?
        .strip_prefix("\",\"event\":{\"type\":\"SpaceCoreMessage\",\"space_id\":\"")?;
    let end = rest.bytes().take(33).position(|c| c == b'"')?;
    if !rest[..end].bytes().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let rest = rest.get(end..)?.strip_prefix("\",\"connection_id\":\"")?;
    let id = rest.get(..36)?;
    if !valid_trace_id(id) {
        return None;
    }
    let rest = rest
        .get(36..)?
        .strip_prefix("\",\"data\":\"{\\\"kind\\\":\\\"response\\\",\\\"id\\\":")?;
    Some((id.into(), numeric_prefix(rest)?))
}

/// How long a connection may be silent. A proxy on the way closes a silent one: a workspace
/// platform after ten minutes, others after one.
const QUIET: std::time::Duration = std::time::Duration::from_secs(30);

/// The next text to send, or a ping when there was nothing to say. `None`: no more texts.
async fn next_message(
    outgoing: &mut mpsc::UnboundedReceiver<String>,
    quiet: std::time::Duration,
) -> Option<Message> {
    match tokio::time::timeout(quiet, outgoing.recv()).await {
        Ok(text) => text.map(|text| Message::Text(text.into())),
        Err(_) => Some(Message::Ping(Default::default())),
    }
}

async fn connection_traced(
    socket: WebSocket,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
    trace: String,
) {
    let (mut sink, stream) = socket.split();
    let (out, mut outgoing) = mpsc::unbounded_channel::<String>();
    let diagnostics = app.diagnostics();
    let writer_trace = trace.clone();
    let writer = tokio::spawn(async move {
        while let Some(message) = next_message(&mut outgoing, QUIET).await {
            let Message::Text(text) = message else {
                if sink.send(message).await.is_err() {
                    break;
                }
                continue;
            };
            let target = output_target(&text, &writer_trace);
            let bytes = text.len();
            let started = std::time::Instant::now();
            if let Some((cid, id)) = &target {
                diagnostics.wire(
                    cid,
                    *id,
                    "send",
                    "begin",
                    crate::diagnostics::WireMetadata {
                        bytes: Some(bytes),
                        ..Default::default()
                    },
                );
            }
            let result = sink.send(Message::Text(text)).await;
            if let Some((cid, id)) = &target {
                diagnostics.wire(
                    cid,
                    *id,
                    "send",
                    "end",
                    crate::diagnostics::WireMetadata {
                        bytes: Some(bytes),
                        elapsed: Some(started.elapsed()),
                        code: Some(if result.is_ok() { "ok" } else { "io" }),
                    },
                );
            }
            if result.is_err() {
                break;
            }
        }
    });
    // Only text messages carry commands; the connection ends at the first error.
    let incoming = stream
        .take_while(|m| std::future::ready(m.is_ok()))
        .filter_map(|m| {
            std::future::ready(match m {
                Ok(Message::Text(text)) => Some(text.to_string()),
                _ => None,
            })
        });
    serve_traced(Box::pin(incoming), out, app, rights, stop, trace).await;
    writer.abort();
}

/// Serves one client over any text channel: the local and LAN WebSockets, and a decrypted
/// relay channel. Every command goes through the same gate.
pub(crate) async fn serve(
    incoming: std::pin::Pin<Box<dyn Stream<Item = String> + Send>>,
    out_text: mpsc::UnboundedSender<String>,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
) {
    serve_traced(incoming, out_text, app, rights, stop, new_id()).await;
}

async fn serve_traced(
    incoming: std::pin::Pin<Box<dyn Stream<Item = String> + Send>>,
    out_text: mpsc::UnboundedSender<String>,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
    trace: String,
) {
    let handler = app.clone();
    serve_with_handler_traced(
        incoming,
        out_text,
        app,
        rights,
        stop,
        move |command| {
            let app = handler.clone();
            // Boxed: a command can start the network listener, whose connections run commands.
            Box::pin(async move { app.handle(command).await })
                as std::pin::Pin<Box<dyn std::future::Future<Output = _> + Send>>
        },
        trace,
    )
    .await;
}

#[cfg(test)]
async fn serve_with_handler<F, Fut>(
    incoming: std::pin::Pin<Box<dyn Stream<Item = String> + Send>>,
    out_text: mpsc::UnboundedSender<String>,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
    handle: F,
) where
    F: Fn(Command) -> Fut + Send,
    Fut:
        std::future::Future<Output = Result<henia_protocol::ResponseData, String>> + Send + 'static,
{
    serve_with_handler_traced(incoming, out_text, app, rights, stop, handle, new_id()).await;
}

async fn serve_with_handler_traced<F, Fut>(
    mut incoming: std::pin::Pin<Box<dyn Stream<Item = String> + Send>>,
    out_text: mpsc::UnboundedSender<String>,
    app: Arc<App>,
    rights: Rights,
    stop: tokio_util::sync::CancellationToken,
    handle: F,
    trace: String,
) where
    F: Fn(Command) -> Fut + Send,
    Fut:
        std::future::Future<Output = Result<henia_protocol::ResponseData, String>> + Send + 'static,
{
    let shared = app.shared();
    let Some(device) = rights.device_stop(&shared) else {
        return;
    };
    let (out, mut outgoing) = mpsc::unbounded_channel::<ServerMessage>();
    let _ = out.send(ServerMessage::Hello {
        protocol_version: PROTOCOL_VERSION,
        core_version: env!("CARGO_PKG_VERSION").to_string(),
    });

    let writer_diagnostics = app.diagnostics();
    let writer_trace = trace.clone();
    let writer = tokio::spawn(async move {
        while let Some(message) = outgoing.recv().await {
            let target = match &message {
                ServerMessage::Response { id, .. } => Some((writer_trace.as_str(), *id)),
                ServerMessage::Event { event, .. } => match event.as_ref() {
                    Event::SpaceCoreMessage {
                        connection_id,
                        data,
                        ..
                    } => response_id(data).map(|id| (connection_id.as_str(), id)),
                    _ => None,
                },
                _ => None,
            };
            let started = std::time::Instant::now();
            if let Some((cid, id)) = target {
                writer_diagnostics.wire(cid, id, "serialize", "begin", Default::default());
            }
            let Ok(json) = serde_json::to_string(&message) else {
                if let Some((cid, id)) = target {
                    writer_diagnostics.wire(
                        cid,
                        id,
                        "serialize",
                        "end",
                        crate::diagnostics::WireMetadata {
                            elapsed: Some(started.elapsed()),
                            code: Some("error"),
                            ..Default::default()
                        },
                    );
                }
                continue;
            };
            if let Some((cid, id)) = target {
                writer_diagnostics.wire(
                    cid,
                    id,
                    "serialize",
                    "end",
                    crate::diagnostics::WireMetadata {
                        bytes: Some(json.len()),
                        elapsed: Some(started.elapsed()),
                        code: Some("ok"),
                    },
                );
            }
            if out_text.send(json).is_err() {
                break;
            }
        }
    });
    let mut events = app.subscribe();
    let mut runtime_events = shared.spaces.subscribe_runtime();
    let runtime_lost = tokio_util::sync::CancellationToken::new();
    let forwarder_lost = runtime_lost.clone();
    let events_out = out.clone();
    let local = matches!(rights, Rights::Local);
    let channels = Arc::new(Mutex::new(PhoneChannels::default()));
    let event_channels = channels.clone();
    let event_diagnostics = app.diagnostics();
    let forwarder = tokio::spawn(async move {
        loop {
            let (session_id, event) = tokio::select! {
                event = runtime_events.recv() => match event {
                    Ok(event) => (String::new(), event),
                    // RPC replies cannot be reconstructed from a later frame. End the
                    // transport so its pending requests fail instead of hanging forever.
                    Err(RecvError::Lagged(_)) => { forwarder_lost.cancel(); break; }
                    Err(RecvError::Closed) => break,
                },
                event = events.recv() => match event {
                    Ok((_, Event::SpaceCoreMessage { .. } | Event::SpaceCoreClosed { .. })) => continue,
                    Ok(event) => event,
                    Err(RecvError::Lagged(_)) => continue,
                    Err(RecvError::Closed) => break,
                },
            };
            if let Event::SpaceCoreMessage {
                connection_id,
                data,
                ..
            } = &event
            {
                if let Some(id) = response_id(data) {
                    event_diagnostics.wire(
                        connection_id,
                        id,
                        "receive",
                        "end",
                        crate::diagnostics::WireMetadata {
                            bytes: Some(data.len()),
                            ..Default::default()
                        },
                    );
                }
            }
            let event = if local {
                if let Event::SpaceCoreClosed {
                    space_id,
                    connection_id,
                    ..
                } = &event
                {
                    crate::lock(&event_channels)
                        .0
                        .remove(&(space_id.clone(), connection_id.clone()));
                }
                event
            } else {
                let Some(event) = crate::lock(&event_channels).event(event) else {
                    continue;
                };
                crate::network::phone_event(event)
            };
            if events_out
                .send(ServerMessage::Event {
                    session_id,
                    event: Box::new(event),
                })
                .is_err()
            {
                break;
            }
        }
    });

    let mut runtime_tasks = tokio::task::JoinSet::new();
    let runtime_slots = Arc::new(tokio::sync::Semaphore::new(64));
    let runtime_bytes = Arc::new(tokio::sync::Semaphore::new(64 << 20));
    let mut file_tasks = tokio::task::JoinSet::new();
    let mut support_tasks = tokio::task::JoinSet::new();
    let support_slots = Arc::new(tokio::sync::Semaphore::new(2));
    let support_bytes = Arc::new(tokio::sync::Semaphore::new(64 << 20));
    let file_slots = Arc::new(tokio::sync::Semaphore::new(8));
    let file_bytes = Arc::new(tokio::sync::Semaphore::new(64 << 20));
    let mut runtime_tail: Option<tokio::sync::oneshot::Receiver<()>> = None;
    loop {
        let text = tokio::select! {
            text = incoming.next() => text,
            _ = stop.cancelled() => break,
            _ = device.cancelled() => break,
            _ = runtime_lost.cancelled() => break,
        };
        let Some(text) = text else {
            break;
        };
        let ClientMessage { id, mut command } = match serde_json::from_str(&text) {
            Ok(message) => message,
            Err(error) => {
                // A newer client may ask what this core does not know: its request ends.
                let id = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|message| message["id"].as_u64()?.try_into().ok())
                    .unwrap_or(0);
                let _ = out.send(ServerMessage::Response {
                    id,
                    result: None,
                    error: Some(format!("Cannot read the message: {error}")),
                });
                continue;
            }
        };
        shared
            .diagnostics
            .wire_received(&trace, id, &command, text.len());
        if !local
            && (matches!(command, Command::PrepareSupportDiagnostics { .. })
                || matches!(
                    command,
                    Command::GetSpaceRuntimeUpdate { .. } | Command::CheckSpaceRuntimeUpdate { .. }
                )
                || matches!(&command, Command::SendSupport { request } if request.diagnostics_id.is_some()))
        {
            let _ = out.send(ServerMessage::Response {
                id,
                result: None,
                error: Some("Diagnostics require the local desktop.".into()),
            });
            continue;
        }
        let support_permit = if matches!(
            command,
            Command::PrepareSupportDiagnostics { .. } | Command::SendSupport { .. }
        ) {
            match (
                support_slots.clone().try_acquire_owned(),
                support_bytes
                    .clone()
                    .try_acquire_many_owned(text.len().max(1).try_into().unwrap_or(u32::MAX)),
            ) {
                (Ok(slot), Ok(bytes)) => Some((slot, bytes)),
                _ => {
                    let _ = out.send(ServerMessage::Response {
                        id,
                        result: None,
                        error: Some("Support operations are busy. Try again later.".into()),
                    });
                    continue;
                }
            }
        } else {
            None
        };
        // A remote browser may wait for its network. Its ordered channel lane must
        // not hold the same socket's local chat, uploads or previews behind it.
        let runtime = matches!(
            command,
            Command::OpenSpaceRuntime { .. }
                | Command::CloseSpaceRuntime { .. }
                | Command::SpaceCoreSend { .. }
                | Command::ConnectSpaceRuntime { .. }
                | Command::SpaceInput { .. }
                | Command::SetSpaceViewport { .. }
                | Command::CloseSpace { .. }
                | Command::DeleteSpace { .. }
                | Command::OpenSpace { .. }
                | Command::RefreshSpace { .. }
                | Command::RefreshSpaceProjects { .. }
                | Command::SaveSpace { .. }
        );
        let runtime_permit = if runtime {
            match (
                runtime_slots.clone().try_acquire_owned(),
                runtime_bytes
                    .clone()
                    .try_acquire_many_owned(text.len().max(1).try_into().unwrap_or(u32::MAX)),
            ) {
                (Ok(permit), Ok(bytes)) => Some((permit, bytes)),
                _ => {
                    let _ = out.send(ServerMessage::Response {
                        id,
                        result: None,
                        error: Some(
                            "The workspace command queue is full. Wait for its current request."
                                .into(),
                        ),
                    });
                    continue;
                }
            }
        } else {
            None
        };
        let file_permit = if matches!(
            command,
            Command::SaveAttachment { .. } | Command::ReadImage { .. }
        ) {
            match (
                file_slots.clone().try_acquire_owned(),
                file_bytes
                    .clone()
                    .try_acquire_many_owned(text.len().max(1).try_into().unwrap_or(u32::MAX)),
            ) {
                (Ok(slot), Ok(bytes)) => Some((slot, bytes)),
                _ => {
                    let _ = out.send(ServerMessage::Response { id, result: None,
                        error: Some("Too many attachment requests. Wait for a current upload or preview to finish.".into()) });
                    continue;
                }
            }
        } else {
            None
        };
        if !local {
            if !rights.still_paired(&shared) {
                break;
            }
            let allowed = rights.command_may(&command)
                && match &command {
                    Command::SetAgentOption {
                        session_id,
                        option_id,
                        value,
                    } => shared.session(session_id).is_ok_and(|session| {
                        crate::network::phone_option_may(
                            &session.info().engine.options,
                            option_id,
                            value,
                        )
                    }),
                    // A model or engine the computer offers: the agent checks its own values,
                    // Henia's loop only takes a model the user left enabled.
                    Command::SetModel {
                        session_id,
                        provider_id,
                        model,
                    } => shared.session(session_id).is_ok_and(|session| {
                        session.is_agent()
                            || crate::engines::phone_target_may(
                                &shared,
                                &henia_protocol::RunTarget::Henia {
                                    provider_id: provider_id.clone(),
                                    model: model.clone(),
                                },
                            )
                    }),
                    Command::ContinueOn { target, .. } => {
                        crate::engines::phone_target_may(&shared, target)
                    }
                    Command::ReviewAction { args, .. } => {
                        serde_json::from_value::<henia_protocol::SecondOpinion>(args.clone())
                            .is_ok_and(|wanted| {
                                wanted.target.is_none_or(|target| {
                                    crate::engines::phone_target_may(&shared, &target)
                                })
                            })
                    }
                    _ => true,
                };
            if !allowed {
                let _ = out.send(ServerMessage::Response {
                    id,
                    result: None,
                    error: Some(
                        "Not allowed from the network: settings, keys and rules change only on the computer."
                            .into(),
                    ),
                });
                continue;
            }
        }
        // The device is the one this connection proved, never one named in the command.
        if let (Rights::Remote { device_id, .. }, Command::SetPushSubscription { endpoint }) =
            (&rights, &command)
        {
            let saved = crate::push::subscribe(&shared, device_id, endpoint.as_deref());
            let _ = out.send(ServerMessage::Response {
                id,
                result: saved.is_ok().then_some(henia_protocol::ResponseData::Ok),
                error: saved.err(),
            });
            continue;
        }
        if !local {
            if let Err(error) = crate::lock(&channels).rewrite(&mut command) {
                let _ = out.send(ServerMessage::Response {
                    id,
                    result: None,
                    error: Some(error),
                });
                continue;
            }
        }
        // Local ids need no rewrite, but this socket still owns its runtime transports.
        let local_open = if local {
            if let Command::OpenSpaceRuntime {
                space_id,
                connection_id,
            } = &command
            {
                let key = (space_id.clone(), connection_id.clone());
                Some(key)
            } else {
                None
            }
        } else {
            None
        };
        // Provider calls and OS process scans must not hold up uploads or messages.
        // Session mutations retain their local order; browser commands have their own lane.
        let background = matches!(
            command,
            Command::ListModels { .. }
                | Command::ListWorkspaces { .. }
                | Command::GetSessionPage { .. }
                | Command::GetSessionContent { .. }
                | Command::ListSessionModels { .. }
                | Command::OpenExternalSession { .. }
                | Command::TestProvider { .. }
                | Command::SetModel { .. }
                | Command::CompactSession { .. }
                | Command::OpenSpace { .. }
                | Command::RefreshSpace { .. }
                | Command::RefreshSpaceProjects { .. }
                | Command::OpenSpaceTerminal { .. }
                | Command::ListSpaceSessions { .. }
                | Command::GetSpaceSessionEvents { .. }
                | Command::SpaceFiles { .. }
                | Command::SpaceEdit { .. }
                | Command::DetectAgents
                | Command::GetLimitsPanel
                | Command::McpServerIcon { .. }
                | Command::ListProcesses
                | Command::StopProcess { .. }
                | Command::CleanSessionFootprint { .. }
                | Command::ListOrphanProcesses
                | Command::StopOrphanProcesses
        );
        // A phone's model choice stays with its session: the model new sessions start with
        // changes only on the computer.
        let handled: std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<henia_protocol::ResponseData, String>>
                    + Send,
            >,
        > = match command {
            Command::SetModel {
                session_id,
                provider_id,
                model,
            } if !local => {
                let app = app.clone();
                Box::pin(async move { app.set_model(session_id, provider_id, model, false).await })
            }
            command => Box::pin(handle(command)),
        };
        let response_trace = trace.clone();
        let response_diagnostics = shared.diagnostics.clone();
        let out = out.clone();
        let command_channels = channels.clone();
        let respond = async move {
            let started = std::time::Instant::now();
            response_diagnostics.wire(&response_trace, id, "handler", "begin", Default::default());
            if let Some(key) = &local_open {
                crate::lock(&command_channels)
                    .0
                    .insert(key.clone(), key.1.clone());
            }
            let handled = crate::diagnostics::trace_wire(response_trace.clone(), id, handled).await;
            response_diagnostics.wire(
                &response_trace,
                id,
                "handler",
                "end",
                crate::diagnostics::WireMetadata {
                    elapsed: Some(started.elapsed()),
                    code: Some(if handled.is_ok() { "ok" } else { "error" }),
                    ..Default::default()
                },
            );
            if handled.is_err() {
                if let Some(key) = local_open {
                    crate::lock(&command_channels).0.remove(&key);
                }
            }
            let (result, error) = match handled {
                Ok(result) if local => (Some(result), None),
                Ok(result) => (Some(crate::network::phone_view(result)), None),
                Err(error) if local => (None, Some(error)),
                Err(error) => (None, Some(crate::network::phone_error(&error))),
            };
            let _ = out.send(ServerMessage::Response { id, result, error });
        };
        if runtime {
            let previous = runtime_tail.take();
            let (finished, next) = tokio::sync::oneshot::channel();
            runtime_tail = Some(next);
            while runtime_tasks.try_join_next().is_some() {}
            runtime_tasks.spawn(async move {
                let _permit = runtime_permit;
                // A dropped predecessor (including panic) also releases the lane.
                if let Some(previous) = previous {
                    let _ = previous.await;
                }
                respond.await;
                let _ = finished.send(());
            });
        } else if let Some(permit) = file_permit {
            while file_tasks.try_join_next().is_some() {}
            file_tasks.spawn(async move {
                let _permit = permit;
                respond.await;
            });
        } else if let Some(permit) = support_permit {
            while support_tasks.try_join_next().is_some() {}
            support_tasks.spawn(async move {
                let _permit = permit;
                respond.await;
            });
        } else if background {
            tokio::spawn(respond);
        } else {
            respond.await;
        }
    }
    // Drop queued opens before closing owned channels, so no late open can escape
    // disconnect cleanup. Local session turns are owned by App, not this socket.
    runtime_tasks.abort_all();
    while runtime_tasks.join_next().await.is_some() {}
    file_tasks.abort_all();
    while file_tasks.join_next().await.is_some() {}
    support_tasks.abort_all();
    while support_tasks.join_next().await.is_some() {}
    forwarder.abort();
    let close = crate::lock(&channels).close_all();
    for command in close {
        let _ = handle(command).await;
    }
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_silent_connection_is_pinged_and_no_text_is_lost() {
        let (out, mut outgoing) = mpsc::unbounded_channel();
        let quiet = std::time::Duration::from_millis(20);
        for _ in 0..2 {
            assert!(matches!(
                next_message(&mut outgoing, quiet).await,
                Some(Message::Ping(_))
            ));
        }
        out.send("one".to_owned()).unwrap();
        out.send("two".to_owned()).unwrap();
        drop(out);
        for text in ["one", "two"] {
            assert_eq!(
                next_message(&mut outgoing, quiet).await,
                Some(Message::Text(text.into()))
            );
        }
        assert_eq!(next_message(&mut outgoing, quiet).await, None);
    }

    #[tokio::test]
    async fn workspace_scan_does_not_block_session_or_office_commands() {
        use tokio::time::{timeout, Duration};
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let (input, incoming) = mpsc::unbounded_channel();
        let incoming = futures_util::stream::unfold(incoming, |mut rx| async {
            rx.recv().await.map(|v| (v, rx))
        });
        let (out, mut replies) = mpsc::unbounded_channel();
        let (started, mut waiting) = mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Notify::new());
        let scan_release = release.clone();
        let handler = app.clone();
        let server = tokio::spawn(serve_with_handler(
            Box::pin(incoming),
            out,
            app.clone(),
            Rights::Local,
            tokio_util::sync::CancellationToken::new(),
            move |command| {
                let handler = handler.clone();
                let release = scan_release.clone();
                let started = started.clone();
                async move {
                    if matches!(command, Command::ListWorkspaces { .. }) {
                        let _ = started.send(());
                        release.notified().await;
                        return Ok(henia_protocol::ResponseData::Workspaces {
                            workspaces: Vec::new(),
                        });
                    }
                    Box::pin(handler.handle(command)).await
                }
            },
        ));
        input
            .send(
                serde_json::to_string(&ClientMessage {
                    id: 1,
                    command: Command::ListWorkspaces { session_id: None },
                })
                .unwrap(),
            )
            .unwrap();
        timeout(Duration::from_secs(3), waiting.recv())
            .await
            .unwrap()
            .unwrap();
        for (id, command) in [(2, Command::ListSessions), (3, Command::ListSpaces)] {
            input
                .send(serde_json::to_string(&ClientMessage { id, command }).unwrap())
                .unwrap();
            let reply = timeout(Duration::from_secs(3), async {
                loop {
                    let reply: ServerMessage =
                        serde_json::from_str(&replies.recv().await.unwrap()).unwrap();
                    if let ServerMessage::Response { id, error, .. } = reply {
                        break (id, error);
                    }
                }
            })
            .await;
            if reply.is_err() {
                release.notify_one();
            }
            assert_eq!(reply.unwrap(), (id, None));
        }
        release.notify_one();
        drop(input);
        timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        app.close().await;
    }

    #[tokio::test]
    async fn a_command_this_core_does_not_know_ends_with_its_own_id() {
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let incoming = futures_util::stream::iter([
            r#"{"id":7,"command":{"type":"FromTheFuture"}}"#.to_string(),
            "not json".to_string(),
        ])
        .chain(futures_util::stream::pending());
        let (out, mut replies) = mpsc::unbounded_channel();
        let handler = app.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let server = tokio::spawn(serve_with_handler(
            Box::pin(incoming),
            out,
            app.clone(),
            Rights::Local,
            stop.clone(),
            move |command| {
                let handler = handler.clone();
                async move { handler.handle(command).await }
            },
        ));
        let mut seen = Vec::new();
        while seen.len() < 2 {
            let text = tokio::time::timeout(std::time::Duration::from_secs(10), replies.recv())
                .await
                .unwrap()
                .unwrap();
            if let Ok(ServerMessage::Response {
                id,
                error: Some(error),
                ..
            }) = serde_json::from_str(&text)
            {
                seen.push((id, error.contains("unknown variant")));
            }
        }
        assert_eq!(seen, [(7, true), (0, false)]);
        stop.cancel();
        server.await.unwrap();
        app.close().await;
    }

    #[tokio::test]
    async fn support_admission_is_bounded_and_disconnect_cancels_own_requests() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::time::{timeout, Duration};
        struct Active(Arc<AtomicUsize>);
        impl Drop for Active {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let data = tempfile::tempdir().unwrap();
        let app = App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let (input, incoming) = mpsc::unbounded_channel();
        let incoming = futures_util::stream::unfold(incoming, |mut rx| async {
            rx.recv().await.map(|v| (v, rx))
        });
        let (out, mut replies) = mpsc::unbounded_channel();
        let (started, mut waiting) = mpsc::unbounded_channel();
        let active = Arc::new(AtomicUsize::new(0));
        let count = active.clone();
        let handler = app.clone();
        let server = tokio::spawn(serve_with_handler(
            Box::pin(incoming),
            out,
            app.clone(),
            Rights::Local,
            tokio_util::sync::CancellationToken::new(),
            move |command| {
                let count = count.clone();
                let started = started.clone();
                let handler = handler.clone();
                async move {
                    if matches!(command, Command::PrepareSupportDiagnostics { .. }) {
                        count.fetch_add(1, Ordering::SeqCst);
                        let _active = Active(count);
                        let _ = started.send(());
                        std::future::pending::<()>().await;
                    }
                    handler.handle(command).await
                }
            },
        ));
        for id in 1..=2 {
            input
                .send(
                    serde_json::to_string(&ClientMessage {
                        id,
                        command: Command::PrepareSupportDiagnostics { space_id: None },
                    })
                    .unwrap(),
                )
                .unwrap();
            timeout(Duration::from_secs(3), waiting.recv())
                .await
                .unwrap()
                .unwrap();
        }
        assert_eq!(active.load(Ordering::SeqCst), 2);
        for (id, command) in [
            (3, Command::PrepareSupportDiagnostics { space_id: None }),
            (4, Command::ListSessions),
        ] {
            input
                .send(serde_json::to_string(&ClientMessage { id, command }).unwrap())
                .unwrap();
            let message = timeout(Duration::from_secs(3), async {
                loop {
                    let message: ServerMessage =
                        serde_json::from_str(&replies.recv().await.unwrap()).unwrap();
                    if matches!(message, ServerMessage::Response { .. }) {
                        break message;
                    }
                }
            })
            .await
            .unwrap();
            let ServerMessage::Response {
                id: reply, error, ..
            } = message
            else {
                unreachable!()
            };
            assert_eq!(reply, id);
            assert_eq!(error.is_some(), id == 3);
        }
        drop(input);
        timeout(Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(active.load(Ordering::SeqCst), 0);
        app.close().await;
    }

    #[tokio::test]
    async fn diagnostic_http_is_loopback_bearer_only_and_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::open(&crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        })
        .unwrap();
        let server = start(app.clone(), 0).await.unwrap();
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let url = format!("http://{}", server.addr);
        assert_eq!(
            client
                .get(format!("{url}/runtime-info"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("{url}/diagnostics?token={}", server.token))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let response = client
            .get(format!("{url}/runtime-info"))
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response
            .headers()
            .contains_key("Access-Control-Allow-Origin"));
        let value: serde_json::Value = response.json().await.unwrap();
        assert_eq!(
            value,
            serde_json::json!({"api":1,"version":env!("CARGO_PKG_VERSION"),"diagnostics":true})
        );
        let response = client
            .get(format!("{url}/diagnostics"))
            .bearer_auth(&server.token)
            .send()
            .await
            .unwrap();
        assert_eq!(response.headers()["Cache-Control"], "no-store");
        let bytes = response.bytes().await.unwrap();
        assert!(bytes.len() <= crate::support_diagnostics::MAX_BYTES);
        let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(value["kind"], "office");
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {}", server.token).parse().unwrap(),
        );
        headers.insert("X-Forwarded-For", "127.0.0.1".parse().unwrap());
        assert!(!internal_access(
            "192.0.2.1:1234".parse().unwrap(),
            &headers,
            &server.token
        ));
        assert!(internal_access(
            "[::1]:1234".parse().unwrap(),
            &headers,
            &server.token
        ));
        app.close().await;
    }

    #[test]
    fn wire_prefix_matches_actual_serde_without_reading_payload() {
        let cid = "12345678-1234-4234-8234-123456789012";
        let inner = serde_json::to_string(&ServerMessage::Response {
            id: u32::MAX,
            result: None,
            error: Some("secret body".into()),
        })
        .unwrap();
        assert_eq!(response_id(&inner), Some(u32::MAX));
        assert_eq!(output_target(&inner, cid), Some((cid.into(), u32::MAX)));
        for session_id in [String::new(), "a".repeat(32)] {
            let outer = serde_json::to_string(&ServerMessage::Event {
                session_id,
                event: Box::new(Event::SpaceCoreMessage {
                    space_id: "b".repeat(32),
                    connection_id: cid.into(),
                    data: inner.clone(),
                }),
            })
            .unwrap();
            assert_eq!(output_target(&outer, "c"), Some((cid.into(), u32::MAX)));
        }
        assert_eq!(
            response_id("{\"kind\":\"response\",\"id\":4294967296,"),
            None
        );
        assert_eq!(response_id("{\"kind\":\"response\",\"id\":1e2,"), None);
        assert_eq!(response_id("{\"kind\":\"event\",\"id\":9,"), None);
        assert_eq!(output_target("secret body", cid), None);
    }

    #[tokio::test]
    async fn slow_control_queries_do_not_block_uploads_previews_or_message_responses() {
        use base64::Engine;
        use futures_util::FutureExt;
        use henia_protocol::ResponseData;
        use tokio::time::{timeout, Duration};

        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let app = App::open(&crate::data::DataDir {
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
        let (input, incoming) = mpsc::unbounded_channel();
        let incoming = futures_util::stream::unfold(incoming, |mut receiver| async move {
            receiver.recv().await.map(|text| (text, receiver))
        });
        let (out, mut replies) = mpsc::unbounded_channel();
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        let (started, mut waiting) = mpsc::unbounded_channel();
        let handler_app = app.clone();
        let handler_gate = gate.clone();
        let stop = tokio_util::sync::CancellationToken::new();
        let server = tokio::spawn(serve_with_handler(
            Box::pin(incoming),
            out,
            app.clone(),
            Rights::Local,
            stop.clone(),
            move |command| {
                let app = handler_app.clone();
                let gate = handler_gate.clone();
                let started = started.clone();
                async move {
                    let held_file = matches!(&command,
                        Command::SaveAttachment { name, .. } if name == "held-upload"
                    ) || matches!(&command,
                        Command::ReadImage { path, .. } if path == "held-preview"
                    );
                    if held_file
                        || matches!(
                            command,
                            Command::ListProcesses
                                | Command::StopProcess { .. }
                                | Command::ListOrphanProcesses
                                | Command::StopOrphanProcesses
                                | Command::DetectAgents
                                | Command::GetLimitsPanel
                                | Command::McpServerIcon { .. }
                                | Command::SaveSpace { .. }
                                | Command::OpenSpaceRuntime { .. }
                                | Command::ConnectSpaceRuntime { .. }
                                | Command::SetSpaceViewport { .. }
                                | Command::PrepareSupportDiagnostics { .. }
                                | Command::SendSupport { .. }
                        )
                    {
                        started.send(()).unwrap();
                        gate.acquire().await.map_err(|e| e.to_string())?.forget();
                        return Ok(ResponseData::OrphanProcesses { processes: vec![] });
                    }
                    app.handle(command).await
                }
            },
        ));
        let send = |id, command| {
            input
                .send(serde_json::to_string(&ClientMessage { id, command }).unwrap())
                .unwrap();
        };
        async fn response(
            replies: &mut mpsc::UnboundedReceiver<String>,
            expected: u32,
        ) -> ServerMessage {
            timeout(Duration::from_secs(5), async {
                loop {
                    let message = serde_json::from_str(&replies.recv().await.unwrap()).unwrap();
                    if let ServerMessage::Response { id, .. } = &message {
                        assert_eq!(*id, expected, "the held process command replied too early");
                        return message;
                    }
                }
            })
            .await
            .expect("a process command blocked the socket")
        }
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
        let outcome = std::panic::AssertUnwindSafe(async {
            for command in [
                Command::PrepareSupportDiagnostics { space_id: None },
                Command::SendSupport {
                    request: henia_protocol::SupportRequest {
                        name: "Own fixture".into(),
                        email: "fixture@example.test".into(),
                        message: "Own test".into(),
                        terms_version: "2026-11-14".into(),
                        privacy_version: "2026-11-14".into(),
                        images: vec![],
                        diagnostics_id: None,
                    },
                },
                Command::StopOrphanProcesses,
                Command::ListOrphanProcesses,
                Command::StopProcess { pid: 0 },
                Command::ListProcesses,
                Command::DetectAgents,
                Command::GetLimitsPanel,
                Command::McpServerIcon {
                    server_id: "held-icon".into(),
                },
                Command::SaveSpace {
                    space: henia_protocol::Space {
                        id: "held-space".into(),
                        name: "Held office".into(),
                        adapter: "browser_runtime".into(),
                        url: "https://example.com".into(),
                        projects: vec![],
                        engines: vec![],
                        connected: false,
                        error: None,
                        policy: Default::default(),
                        runtime_url: None,
                    },
                },
                Command::OpenSpaceRuntime {
                    space_id: "missing".into(),
                    connection_id: uuid::Uuid::new_v4().to_string(),
                },
                Command::ConnectSpaceRuntime {
                    space_id: "missing".into(),
                    url: String::new(),
                    token: String::new(),
                    restart: false,
                },
                Command::SetSpaceViewport {
                    space_id: "missing".into(),
                    width: 1280,
                    height: 800,
                },
                Command::SaveAttachment {
                    session_id: session.info.id.clone(),
                    name: "held-upload".into(),
                    data: String::new(),
                },
                Command::ReadImage {
                    session_id: session.info.id.clone(),
                    path: "held-preview".into(),
                },
            ] {
                send(1, command);
                timeout(Duration::from_secs(5), waiting.recv())
                    .await
                    .unwrap()
                    .unwrap();
                send(
                    2,
                    Command::SaveAttachment {
                        session_id: session.info.id.clone(),
                        name: "preview.png".into(),
                        data: base64::engine::general_purpose::STANDARD.encode(png),
                    },
                );
                let ServerMessage::Response {
                    result: Some(ResponseData::Attachment { path }),
                    error: None,
                    ..
                } = response(&mut replies, 2).await
                else {
                    panic!("attachment");
                };
                send(
                    3,
                    Command::ReadImage {
                        session_id: session.info.id.clone(),
                        path,
                    },
                );
                assert!(
                    matches!(response(&mut replies, 3).await, ServerMessage::Response {
                result: Some(ResponseData::ImageData { data_url }), error: None, ..
            } if data_url.starts_with("data:image/png;base64,"))
                );
                // An invalid session deliberately avoids starting an external provider. Its
                // error must still arrive while cleanup is held, like any message response.
                send(
                    4,
                    Command::SendMessage {
                        session_id: "missing".into(),
                        text: "hello".into(),
                        delivery: None,
                    },
                );
                assert!(matches!(
                    response(&mut replies, 4).await,
                    ServerMessage::Response { error: Some(_), .. }
                ));
                send(
                    5,
                    Command::SaveAttachment {
                        session_id: session.info.id.clone(),
                        name: "report.txt".into(),
                        data: base64::engine::general_purpose::STANDARD
                            .encode(b"document attachment"),
                    },
                );
                let ServerMessage::Response {
                    result: Some(ResponseData::Attachment { path }),
                    error: None,
                    ..
                } = response(&mut replies, 5).await
                else {
                    panic!("document attachment");
                };
                assert_eq!(
                    std::fs::read_to_string(path).unwrap(),
                    "document attachment"
                );
                gate.add_permits(1);
                response(&mut replies, 1).await;
            }
        })
        .catch_unwind()
        .await;
        gate.close();
        stop.cancel();
        timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        app.close().await;
        outcome.unwrap();
    }

    #[tokio::test]
    async fn file_lane_bounds_release_and_disconnect_do_not_hold_local_requests() {
        use futures_util::FutureExt;
        use henia_protocol::ResponseData;
        use tokio::time::{timeout, Duration};

        for mode in ["slots", "bytes", "error", "panic", "disconnect"] {
            let data = tempfile::tempdir().unwrap();
            let app = App::open(&crate::data::DataDir {
                path: data.path().into(),
                portable: true,
            })
            .unwrap();
            let (input, incoming) = mpsc::unbounded_channel();
            let incoming = futures_util::stream::unfold(incoming, |mut receiver| async move {
                receiver.recv().await.map(|text| (text, receiver))
            });
            let (out, mut replies) = mpsc::unbounded_channel();
            let (started, mut starts) = mpsc::unbounded_channel();
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            let handler_gate = gate.clone();
            let stop = tokio_util::sync::CancellationToken::new();
            let server = tokio::spawn(serve_with_handler(
                Box::pin(incoming),
                out,
                app.clone(),
                Rights::Local,
                stop.clone(),
                move |command| {
                    let gate = handler_gate.clone();
                    let started = started.clone();
                    async move {
                        if let Command::SaveAttachment { name, .. } = command {
                            started.send(name.clone()).unwrap();
                            if name != "after" {
                                gate.acquire().await.map_err(|e| e.to_string())?.forget();
                                if mode == "error" {
                                    return Err("injected file error".into());
                                }
                                assert_ne!(mode, "panic", "injected file panic");
                            }
                        }
                        Ok(ResponseData::Ok)
                    }
                },
            ));
            let send = |id, command| {
                input
                    .send(serde_json::to_string(&ClientMessage { id, command }).unwrap())
                    .unwrap();
            };
            let outcome = std::panic::AssertUnwindSafe(async {
                let count = if mode == "bytes" { 2 } else { 8 };
                for i in 0..count {
                    send(
                        i,
                        Command::SaveAttachment {
                            session_id: "fixture".into(),
                            name: format!("held-{i}"),
                            data: if mode == "bytes" {
                                "x".repeat(24 << 20)
                            } else {
                                String::new()
                            },
                        },
                    );
                    assert_eq!(
                        timeout(Duration::from_secs(5), starts.recv())
                            .await
                            .unwrap(),
                        Some(format!("held-{i}"))
                    );
                }
                send(
                    20,
                    Command::SaveAttachment {
                        session_id: "fixture".into(),
                        name: "overflow".into(),
                        data: if mode == "bytes" {
                            "x".repeat(24 << 20)
                        } else {
                            String::new()
                        },
                    },
                );
                send(21, Command::ListSessions);
                timeout(Duration::from_secs(5), async {
                    let mut seen = 0;
                    while seen < 2 {
                        if let ServerMessage::Response { id, error, .. } =
                            serde_json::from_str(&replies.recv().await.unwrap()).unwrap()
                        {
                            if id == 20 {
                                assert!(error.unwrap().contains("Too many attachment requests"));
                            } else {
                                assert_eq!(id, 21);
                                assert!(error.is_none());
                            }
                            seen += 1;
                        }
                    }
                })
                .await
                .unwrap();
                assert!(starts.try_recv().is_err(), "overload reached the handler");
                if mode != "disconnect" {
                    gate.add_permits(count as usize);
                    // Admission, not a handler marker, proves that a completed task
                    // has actually released its permits, including after panic.
                    send(
                        22,
                        Command::SaveAttachment {
                            session_id: "fixture".into(),
                            name: "after".into(),
                            data: String::new(),
                        },
                    );
                    timeout(Duration::from_secs(5), async {
                        loop {
                            if let ServerMessage::Response { id: 22, error, .. } =
                                serde_json::from_str::<ServerMessage>(
                                    &replies.recv().await.unwrap(),
                                )
                                .unwrap()
                            {
                                if let Some(error) = error {
                                    assert!(error.contains("Too many attachment requests"));
                                    tokio::task::yield_now().await;
                                    send(
                                        22,
                                        Command::SaveAttachment {
                                            session_id: "fixture".into(),
                                            name: "after".into(),
                                            data: String::new(),
                                        },
                                    );
                                } else {
                                    break;
                                }
                            }
                        }
                    })
                    .await
                    .unwrap();
                    assert_eq!(
                        timeout(Duration::from_secs(5), starts.recv())
                            .await
                            .unwrap(),
                        Some("after".into())
                    );
                }
            })
            .catch_unwind()
            .await;
            gate.close();
            stop.cancel();
            timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
            app.close().await;
            outcome.unwrap();
        }
    }

    #[tokio::test]
    async fn runtime_lane_preserves_order_releases_errors_and_cancels_queued_opens() {
        use henia_protocol::ResponseData;
        use tokio::time::{timeout, Duration};
        for mode in [
            "ok",
            "error",
            "panic",
            "retry",
            "disconnect",
            "full",
            "bytes",
            "profile",
        ] {
            let data = tempfile::tempdir().unwrap();
            let app = App::open(&crate::data::DataDir {
                path: data.path().into(),
                portable: true,
            })
            .unwrap();
            let (input, incoming) = mpsc::unbounded_channel();
            let incoming = futures_util::stream::unfold(incoming, |mut receiver| async move {
                receiver.recv().await.map(|text| (text, receiver))
            });
            let (out, mut replies) = mpsc::unbounded_channel();
            let (started, mut starts) = mpsc::unbounded_channel();
            let gate = Arc::new(tokio::sync::Semaphore::new(0));
            let handler_gate = gate.clone();
            let opens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let stop = tokio_util::sync::CancellationToken::new();
            let server = tokio::spawn(serve_with_handler(
                Box::pin(incoming),
                out,
                app.clone(),
                Rights::Local,
                stop.clone(),
                move |command| {
                    let gate = handler_gate.clone();
                    let started = started.clone();
                    let opens = opens.clone();
                    async move {
                        let label = match command {
                            Command::OpenSpaceRuntime { .. } | Command::SaveSpace { .. } => "open",
                            Command::SpaceCoreSend { .. } | Command::DeleteSpace { .. } => "send",
                            Command::CloseSpaceRuntime { .. } | Command::OpenSpace { .. } => {
                                "close"
                            }
                            _ => "local",
                        };
                        started.send(label).unwrap();
                        if label == "open"
                            && opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0
                        {
                            gate.acquire().await.map_err(|e| e.to_string())?.forget();
                            if mode == "error" || mode == "retry" {
                                return Err("open failed".into());
                            }
                            assert_ne!(mode, "panic", "injected runtime panic");
                        }
                        Ok(ResponseData::Ok)
                    }
                },
            ));
            let connection = uuid::Uuid::new_v4().to_string();
            let send = |id, command| {
                input
                    .send(serde_json::to_string(&ClientMessage { id, command }).unwrap())
                    .unwrap();
            };
            send(
                1,
                if mode == "profile" {
                    Command::SaveSpace { space: serde_json::from_value(serde_json::json!({
                    "id": "fixture", "name": "Office", "adapter": "browser_runtime", "url": "https://example.com"
                })).unwrap() }
                } else {
                    Command::OpenSpaceRuntime {
                        space_id: "missing".into(),
                        connection_id: connection.clone(),
                    }
                },
            );
            assert_eq!(
                timeout(Duration::from_secs(5), starts.recv())
                    .await
                    .unwrap(),
                Some("open")
            );
            if mode == "retry" {
                send(
                    5,
                    Command::OpenSpaceRuntime {
                        space_id: "missing".into(),
                        connection_id: connection.clone(),
                    },
                );
            }
            let count = if mode == "full" {
                64
            } else if mode == "bytes" {
                3
            } else {
                1
            };
            for i in 0..count {
                send(
                    10 + i,
                    if mode == "profile" {
                        Command::DeleteSpace {
                            space_id: "fixture".into(),
                        }
                    } else {
                        Command::SpaceCoreSend {
                            space_id: "missing".into(),
                            connection_id: connection.clone(),
                            data: if mode == "bytes" {
                                "x".repeat(24 << 20)
                            } else {
                                "{}".into()
                            },
                        }
                    },
                );
            }
            if !matches!(mode, "full" | "bytes" | "retry") {
                send(
                    2,
                    if mode == "profile" {
                        Command::OpenSpace {
                            space_id: "fixture".into(),
                        }
                    } else {
                        Command::CloseSpaceRuntime {
                            space_id: "missing".into(),
                            connection_id: connection.clone(),
                        }
                    },
                );
            }
            send(3, Command::ListSessions);
            let overflow = timeout(Duration::from_secs(10), async {
                let mut overflow = false;
                loop {
                    if let ServerMessage::Response { id, error, .. } =
                        serde_json::from_str(&replies.recv().await.unwrap()).unwrap()
                    {
                        if id == 3 {
                            break overflow;
                        }
                        assert!(matches!(mode, "full" | "bytes"));
                        assert!(error.unwrap().contains("queue is full"));
                        overflow = true;
                    }
                }
            })
            .await
            .unwrap();
            assert_eq!(overflow, matches!(mode, "full" | "bytes"));
            assert_eq!(
                timeout(Duration::from_secs(5), starts.recv())
                    .await
                    .unwrap(),
                Some("local")
            );
            assert!(
                starts.try_recv().is_err(),
                "queued runtime commands overtook the held open"
            );
            if mode == "disconnect" {
                stop.cancel();
            } else {
                gate.add_permits(1);
                if mode == "retry" {
                    assert_eq!(
                        timeout(Duration::from_secs(5), starts.recv())
                            .await
                            .unwrap(),
                        Some("open")
                    );
                }
                if !matches!(mode, "full" | "bytes") {
                    assert_eq!(
                        timeout(Duration::from_secs(5), starts.recv())
                            .await
                            .unwrap(),
                        Some("send")
                    );
                    if mode != "retry" {
                        assert_eq!(
                            timeout(Duration::from_secs(5), starts.recv())
                                .await
                                .unwrap(),
                            Some("close")
                        );
                    }
                }
                stop.cancel();
            }
            timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
            if mode == "disconnect" || mode == "retry" {
                assert_eq!(
                    timeout(Duration::from_secs(5), starts.recv())
                        .await
                        .unwrap(),
                    Some("close")
                );
                assert!(starts.try_recv().is_err());
            }
            app.close().await;
        }
    }

    #[test]
    fn push_subscriptions_come_from_remote_phones_only() {
        let command = Command::SetPushSubscription { endpoint: None };
        let remote = Rights::Remote {
            device_id: "own".into(),
            recovered: false,
        };
        assert!(remote.command_may(&command));
        assert!(remote.command_may(&Command::GetPushKey));
        let lan = Rights::Network {
            device_id: "own".into(),
        };
        assert!(!lan.command_may(&command));
        assert!(!lan.command_may(&Command::GetPushKey));
    }

    #[test]
    fn recovery_key_is_only_for_the_authenticated_remote_device_or_local_admin() {
        let own = Command::SetRemoteRecoveryKey {
            device_id: "own".into(),
            public_key: "key".into(),
        };
        let other = Command::SetRemoteRecoveryKey {
            device_id: "other".into(),
            public_key: "key".into(),
        };
        let remote = Rights::Remote {
            device_id: "own".into(),
            recovered: false,
        };
        assert!(remote.command_may(&own));
        assert!(!remote.command_may(&other));
        assert!(!Rights::Network {
            device_id: "own".into()
        }
        .command_may(&own));
        assert!(Rights::Local.command_may(&own));
        assert!(Rights::Local.command_may(&other));
        let nested = Command::SpaceCoreSend {
            space_id: "office".into(),
            connection_id: new_id(),
            data: serde_json::to_string(&ClientMessage {
                id: 1,
                command: own,
            })
            .unwrap(),
        };
        assert!(!remote.command_may(&nested));
    }

    fn open(space: &str, cid: &str) -> Command {
        Command::OpenSpaceRuntime {
            space_id: space.into(),
            connection_id: cid.into(),
        }
    }
    fn cid(command: &Command) -> &str {
        match command {
            Command::OpenSpaceRuntime { connection_id, .. }
            | Command::CloseSpaceRuntime { connection_id, .. }
            | Command::SpaceCoreSend { connection_id, .. } => connection_id,
            _ => panic!("not a channel command"),
        }
    }
    #[test]
    fn channels_are_private_rewritten_bounded_and_released_by_owned_close() {
        let mut a = PhoneChannels::default();
        let mut b = PhoneChannels::default();
        let mut first = open("office", "external");
        a.rewrite(&mut first).unwrap();
        let internal = cid(&first).to_owned();
        assert_eq!(
            internal.len(),
            36,
            "Office runtime requires a hyphenated UUID"
        );
        uuid::Uuid::parse_str(&internal).unwrap();
        assert_ne!(internal, "external");
        let mut repeat = open("office", "external");
        a.rewrite(&mut repeat).unwrap();
        assert_eq!(cid(&repeat), internal);
        let mut other = open("office", "external");
        b.rewrite(&mut other).unwrap();
        assert_ne!(cid(&other), internal);
        for space in ["office", "other"] {
            let mut send = Command::SpaceCoreSend {
                space_id: space.into(),
                connection_id: internal.clone(),
                data: "".into(),
            };
            assert!(b.rewrite(&mut send).is_err());
            let mut close = Command::CloseSpaceRuntime {
                space_id: space.into(),
                connection_id: internal.clone(),
            };
            assert!(b.rewrite(&mut close).is_err());
        }

        let mut close = Command::CloseSpaceRuntime {
            space_id: "office".into(),
            connection_id: "external".into(),
        };
        a.rewrite(&mut close).unwrap();
        assert_eq!(cid(&close), internal);
        assert!(a
            .event(Event::SpaceFrame {
                space_id: "office".into(),
                frame: "secret".into(),
                width: 1,
                height: 1
            })
            .is_none());
        assert!(a
            .event(Event::SpaceCoreMessage {
                space_id: "other".into(),
                connection_id: internal.clone(),
                data: "".into()
            })
            .is_none());
        let mut send = Command::SpaceCoreSend {
            space_id: "office".into(),
            connection_id: "external".into(),
            data: "data".into(),
        };
        a.rewrite(&mut send).unwrap();
        assert_eq!(cid(&send), internal);
        let message = Event::SpaceCoreMessage {
            space_id: "office".into(),
            connection_id: internal.clone(),
            data: "hello".into(),
        };
        assert!(b.event(message.clone()).is_none());
        assert!(
            matches!(a.event(message), Some(Event::SpaceCoreMessage { connection_id, data, .. }) if connection_id=="external" && data=="hello")
        );
        for n in 1..16 {
            a.rewrite(&mut open("office", &n.to_string())).unwrap();
        }
        assert!(a.rewrite(&mut open("office", "overflow")).is_err());
        let closed = Event::SpaceCoreClosed {
            space_id: "office".into(),
            connection_id: internal,
            code: 1000,
        };
        assert!(
            matches!(a.event(closed), Some(Event::SpaceCoreClosed { connection_id, .. }) if connection_id=="external")
        );
        a.rewrite(&mut open("office", "overflow")).unwrap();
        let owned = a.close_all();
        assert_eq!(owned.len(), 16);
        assert!(a.0.is_empty());
        assert_eq!(b.0.len(), 1);
        assert!(owned
            .iter()
            .all(|command| !b.0.values().any(|other| other == cid(command))));
        assert!(a
            .event(Event::SpaceTerminalClosed {
                space_id: "office".into(),
                project_id: "p".into(),
                code: 1000
            })
            .is_none());
    }
}
