//! The address local programs call to start a task: `POST http://127.0.0.1:<port>/hook/<id>`
//! with the task's secret as `Authorization: Bearer`. It listens on this computer only, and
//! only while a task wants it. The port stays the same after a restart.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{to_bytes, Body};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::routing::post;
use axum::Router;
use henia_protocol::Schedule;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::events::{self, Called};
use crate::store::Store;

const PORT: &str = "event_hook_port";
/// Below the ports systems hand out by themselves.
const PORTS: std::ops::Range<u16> = 28_411..28_511;
const MAX_BODY: usize = 64 * 1024;
const READ: Duration = Duration::from_secs(10);
const AGAIN_MS: u64 = 60_000;
const AT_ONCE: usize = 8;

pub(crate) struct Listening {
    stop: CancellationToken,
}

impl Drop for Listening {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// The port of this data folder: chosen once, among those free at that time.
pub(crate) fn port(store: &Store) -> Result<u16, String> {
    if let Some(port) = store.json_setting::<u16>(PORT)? {
        return Ok(port);
    }
    let port = PORTS
        .into_iter()
        .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .ok_or("No free port for the webhook on this computer.")?;
    store.set_json_setting(PORT, &port)?;
    Ok(port)
}

/// Opens or closes the listener as the tasks need it. Returns when to try again.
pub(crate) async fn keep_listening(
    shared: &Arc<Shared>,
    listening: &mut Option<Listening>,
    tasks: impl Iterator<Item = &Schedule>,
) -> Option<u64> {
    let tasks: Vec<&Schedule> = tasks.collect();
    if tasks.is_empty() {
        *listening = None;
        return None;
    }
    let mut error = None;
    if listening.is_none() {
        let opened = match port(&shared.store) {
            Ok(port) => TcpListener::bind(("127.0.0.1", port))
                .await
                .map_err(|e| format!("The webhook cannot listen on port {port}: {e}")),
            Err(error) => Err(error),
        };
        match opened {
            Ok(listener) => *listening = Some(serve(shared, listener)),
            Err(text) => error = Some(text),
        }
    }
    for task in tasks {
        events::note_hook(shared, &task.id, error.clone());
    }
    error.map(|_| AGAIN_MS)
}

fn serve(shared: &Arc<Shared>, listener: TcpListener) -> Listening {
    let stop = shared.events_watch.stop.child_token();
    let port = listener.local_addr().map_or(0, |a| a.port());
    let state = Hook {
        shared: Arc::downgrade(shared),
        hosts: [format!("127.0.0.1:{port}"), format!("localhost:{port}")],
        slots: Arc::new(tokio::sync::Semaphore::new(AT_ONCE)),
    };
    let router = Router::new()
        .route("/hook/{id}", post(call))
        .with_state(Arc::new(state));
    let ended = stop.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = ended.cancelled() => {}
            _ = async { axum::serve(listener, router).await } => {}
        }
    });
    Listening { stop }
}

struct Hook {
    shared: std::sync::Weak<Shared>,
    hosts: [String; 2],
    slots: Arc<tokio::sync::Semaphore>,
}

async fn call(
    State(hook): State<Arc<Hook>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> StatusCode {
    let Some(shared) = hook.shared.upgrade() else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let text = |name| headers.get(name).and_then(|v| v.to_str().ok());
    // A web page reaches this address under a name of its own at most.
    if !text(header::HOST).is_some_and(|h| hook.hosts.iter().any(|x| x == h))
        || headers.contains_key(header::ORIGIN)
    {
        return StatusCode::FORBIDDEN;
    }
    let Ok(_slot) = hook.slots.try_acquire() else {
        return StatusCode::TOO_MANY_REQUESTS;
    };
    // The secret comes before everything else, and a wrong one tells nothing about the task.
    let given = text(header::AUTHORIZATION).and_then(|h| h.strip_prefix("Bearer "));
    let known = match crate::spaces::valid_id(&id) {
        true => events::secret(&shared, &id),
        false => None,
    };
    let fits = crate::network::same(
        given.unwrap_or_default(),
        known.as_deref().unwrap_or(&"-".repeat(64)),
    );
    if !fits || known.is_none() {
        return StatusCode::UNAUTHORIZED;
    }
    let body = match tokio::time::timeout(READ, to_bytes(body, MAX_BODY)).await {
        Ok(Ok(body)) => body,
        Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE,
        Err(_) => return StatusCode::REQUEST_TIMEOUT,
    };
    match events::called(&shared, &id, &body) {
        Called::Accepted => StatusCode::ACCEPTED,
        Called::Off => StatusCode::CONFLICT,
        Called::Full => StatusCode::TOO_MANY_REQUESTS,
    }
}
