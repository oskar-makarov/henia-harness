//! Access from a phone over the local network: off by default, paired devices only, and a
//! network client may only look, send messages and answer permissions.
//!
//! The connection is plain HTTP and WebSocket: anyone on the same network can read the
//! traffic, the device token included. Turn it on only on a network you trust.

use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Query, State};
use axum::http::{header, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use henia_protocol::{Command, Device, NetworkSettings, Pairing, PermissionDecision};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::server::{self, Rights};
use crate::store::Store;
use crate::{lock, new_id, App};

const SETTINGS: &str = "network_settings";
const DEVICES: &str = "network_devices";
const CODE_LIFETIME: Duration = Duration::from_secs(5 * 60);
const CODE_TRIES: u32 = 5;

#[derive(Default)]
pub struct Network {
    listening: Mutex<Option<Listening>>,
    code: Mutex<Option<Code>>,
    /// Held across every read and write of the paired devices.
    devices: Mutex<()>,
    /// Ends the connections of a device when it is unpaired.
    device_stops: Mutex<std::collections::HashMap<String, CancellationToken>>,
}

struct Listening {
    addr: SocketAddr,
    /// Ends the listener and every connection it accepted.
    stop: CancellationToken,
}

struct Code {
    code: String,
    expires_at: u64,
    wrong_tries: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDevice {
    id: String,
    name: String,
    token_sha256: String,
    paired_at: u64,
    last_seen: Option<u64>,
}

pub fn settings(store: &Store) -> NetworkSettings {
    store
        .json_setting(SETTINGS)
        .ok()
        .flatten()
        .unwrap_or_default()
}

fn stored_devices(store: &Store) -> Vec<StoredDevice> {
    store
        .json_setting(DEVICES)
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub fn devices(store: &Store) -> Vec<Device> {
    stored_devices(store)
        .into_iter()
        .map(|d| Device {
            id: d.id,
            name: d.name,
            paired_at: d.paired_at,
            last_seen: d.last_seen,
        })
        .collect()
}

pub(crate) fn revoke(shared: &Shared, device_id: &str) -> Result<(), String> {
    let _guard = lock(&shared.network.devices);
    let mut devices = stored_devices(&shared.store);
    devices.retain(|d| d.id != device_id);
    shared.store.set_json_setting(DEVICES, &devices)?;
    // Its open connections end now.
    if let Some(stop) = lock(&shared.network.device_stops).remove(device_id) {
        stop.cancel();
    }
    Ok(())
}

/// What ends a paired device's connections, or `None` when it is not paired (any more).
pub(crate) fn device_stop(shared: &Shared, device_id: &str) -> Option<CancellationToken> {
    let _guard = lock(&shared.network.devices);
    if !is_paired(shared, device_id) {
        return None;
    }
    Some(
        lock(&shared.network.device_stops)
            .entry(device_id.to_string())
            .or_default()
            .clone(),
    )
}

pub(crate) fn is_paired(shared: &Shared, device_id: &str) -> bool {
    stored_devices(&shared.store)
        .iter()
        .any(|d| d.id == device_id)
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Compares in time that does not depend on where the values differ.
pub(crate) fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// The device a token belongs to, noting that it was seen.
pub(crate) fn device_of(shared: &Shared, token: &str) -> Option<String> {
    let hash = sha256(token);
    let _guard = lock(&shared.network.devices);
    let mut devices = stored_devices(&shared.store);
    let device = devices.iter_mut().find(|d| same(&d.token_sha256, &hash))?;
    device.last_seen = Some(shared.clock.now_ms());
    let id = device.id.clone();
    let _ = shared.store.set_json_setting(DEVICES, &devices);
    Some(id)
}

/// Whether a network client may run the command: looking, sending messages, answering
/// permissions once and archiving. Deleting stays with the user at the computer. Everything
/// else, every command added later included, is refused.
pub fn phone_session_may(command: &Command) -> bool {
    match command {
        Command::ListSessions
        | Command::ListProjectGroups
        | Command::GetSession { .. }
        | Command::GetSessionPage { .. }
        | Command::GetSessionContent { .. }
        | Command::ReadImage { .. }
        | Command::ReadMedia { .. }
        | Command::SaveAttachment { .. }
        | Command::GetLimitsPanel
        | Command::GetSystemPrompt { .. }
        | Command::GetLastRequest { .. }
        | Command::GetUsage { .. }
        | Command::GetLimits
        | Command::GetUsageSummary
        | Command::SendMessage { .. }
        | Command::AnswerQuestion { .. }
        | Command::SendNow { .. }
        | Command::CancelQueued { .. }
        | Command::Stop { .. }
        | Command::ContinueNow { .. }
        | Command::CancelWait { .. }
        | Command::ArchiveSession { .. }
        | Command::UnarchiveSession { .. }
        // A phone may watch the boards and stop everything; opening a port and writing to
        // a board stay with the user at the computer.
        | Command::GetHardware
        | Command::ListSerialPorts
        | Command::SerialHistory { .. }
        | Command::StopAllHardware => true,
        // The evidence of a session a phone may read, against the files as they are now.
        // The answer then has nothing of the project's commands and folder.
        Command::GetQuality { session_id, .. } => session_id.is_some(),
        // How the session's pull request stands. Opening one, pushing and passing on what
        // reviewers wrote stay with the user at the computer.
        Command::GetPullRequest { .. } => true,
        // Another engine reads the change of a turn. The other review actions click and
        // type in the app on the computer.
        Command::ReviewAction { action, .. } => action == crate::review::SECOND_OPINION,
        // "Always" writes a rule and a changed command rewrites what runs: both stay with
        // the user at the computer.
        Command::ResolvePermission { decision, .. } => matches!(
            decision,
            PermissionDecision::AllowOnce | PermissionDecision::Deny
        ),
        _ => false,
    }
}

pub fn network_may(command: &Command) -> bool {
    match command {
        Command::GetLook
        | Command::ListSpaces
        | Command::SpaceFiles { .. }
        | Command::OpenSpace { .. }
        | Command::RefreshSpace { .. }
        | Command::RefreshSpaceProjects { .. }
        | Command::ListSpaceSessions { .. }
        | Command::OpenSpaceRuntime { .. }
        | Command::CloseSpaceRuntime { .. } => true,
        // The session's access mode. The phone app asks twice before full access.
        Command::SetPermissionMode { .. } => true,
        // The session's model, its agent's options and the engine it goes on with, chosen
        // among the providers and agents set up on the computer, as the composer does there.
        // Adding, editing or enabling providers and models stays with the computer, and the
        // provider list reaches a phone without addresses (see `phone_view`).
        Command::ListProviders
        | Command::GetModelCatalog { .. }
        | Command::RefreshModels { .. }
        | Command::ListSessionModels { .. }
        | Command::SetModel { .. }
        | Command::SetAgentOption { .. }
        | Command::ListEngineTargets { .. }
        | Command::ContinueOn { .. } => true,
        Command::SpaceCoreSend { data, .. } => {
            data.len() <= 48 << 20
                && serde_json::from_str::<henia_protocol::ClientMessage>(data).is_ok_and(
                    |message| {
                        // In a workspace the access mode too; its model and engine do not.
                        phone_session_may(&message.command)
                            || matches!(message.command, Command::SetPermissionMode { .. })
                    },
                )
        }
        _ => phone_session_may(command),
    }
}

/// Which agent option a phone may set: the model or reasoning level, to a value the agent
/// listed. The agent's mode and its own options (approvals, sandboxes) stay with the computer.
pub fn phone_option_may(
    options: &[henia_protocol::AgentOption],
    option_id: &str,
    value: &str,
) -> bool {
    options.iter().any(|option| {
        option.id == option_id
            && matches!(
                option.category.as_deref(),
                Some("model" | "thought_level" | "model_config")
            )
            && option.values.iter().any(|v| v.value == value)
    })
}

/// An error as a phone sees it: web addresses, such as a provider's, are left out, as
/// `phone_view` leaves them out of the provider list.
pub fn phone_error(text: &str) -> String {
    static ADDRESS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)\b(?:https?|wss?)://[^\s"'<>)\]]+"#).expect("address pattern")
    });
    ADDRESS.replace_all(text, "[address]").into_owned()
}

fn phone_review(review: &mut henia_protocol::Review) {
    review.error = review.error.as_deref().map(phone_error);
}

fn phone_session(mut info: henia_protocol::SessionInfo) -> henia_protocol::SessionInfo {
    info.last_error = info.last_error.as_deref().map(phone_error);
    if let Some(wait) = info.limit_wait.as_mut() {
        wait.message = phone_error(&wait.message);
    }
    info
}

/// What a phone sees of an event: errors without addresses.
pub fn phone_event(event: henia_protocol::Event) -> henia_protocol::Event {
    use henia_protocol::Event;
    match event {
        Event::Error { message } => Event::Error {
            message: phone_error(&message),
        },
        Event::SessionUpdated { session } => Event::SessionUpdated {
            session: phone_session(session),
        },
        Event::ReviewReady { mut review } => {
            phone_review(&mut review);
            Event::ReviewReady { review }
        }
        other => other,
    }
}

/// What a phone sees of an answer: providers without their address or extra request JSON,
/// sessions without addresses in their errors.
pub fn phone_view(data: henia_protocol::ResponseData) -> henia_protocol::ResponseData {
    match data {
        henia_protocol::ResponseData::Sessions { sessions } => {
            henia_protocol::ResponseData::Sessions {
                sessions: sessions.into_iter().map(phone_session).collect(),
            }
        }
        henia_protocol::ResponseData::Quality {
            quality,
            mut evidence,
        } => {
            for review in evidence.iter_mut().flatten().flat_map(|e| &mut e.reviews) {
                phone_review(review);
            }
            henia_protocol::ResponseData::Quality { quality, evidence }
        }
        henia_protocol::ResponseData::Session { mut session } => {
            session.info = phone_session(session.info);
            henia_protocol::ResponseData::Session { session }
        }
        henia_protocol::ResponseData::Providers { providers } => {
            henia_protocol::ResponseData::Providers {
                providers: providers
                    .into_iter()
                    .map(|provider| henia_protocol::ProviderInfo {
                        base_url: String::new(),
                        extra_body: None,
                        ..provider
                    })
                    .collect(),
            }
        }
        other => other,
    }
}

/// The address phones use: the computer's address on the local network.
fn lan_ip(bound: IpAddr) -> IpAddr {
    if !bound.is_unspecified() {
        return bound;
    }
    // Connecting a UDP socket sends nothing; it only picks the outgoing interface.
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("192.0.2.1:9").map(|_| s))
        .and_then(|s| s.local_addr())
        .map(|a| a.ip())
        .unwrap_or(bound)
}

impl Network {
    pub fn address(&self) -> Option<String> {
        lock(&self.listening)
            .as_ref()
            .map(|l| format!("http://{}:{}", lan_ip(l.addr.ip()), l.addr.port()))
    }

    fn stop(&self) {
        if let Some(listening) = lock(&self.listening).take() {
            listening.stop.cancel();
        }
    }
}

/// Starts or stops listening to match the settings.
pub(crate) fn apply(shared: &Arc<Shared>, settings: &NetworkSettings) -> Result<(), String> {
    if !settings.enabled {
        shared.network.stop();
        return Ok(());
    }
    // Already there: the old listener still holds the port until its task ends, so
    // binding it again would fail and leave access off.
    let same = lock(&shared.network.listening)
        .as_ref()
        .is_some_and(|l| settings.port != 0 && l.addr.port() == settings.port);
    if same {
        return Ok(());
    }
    let bind: IpAddr = std::env::var("HENIA_NETWORK_BIND")
        .ok()
        .and_then(|b| b.parse().ok())
        .unwrap_or(IpAddr::from([0, 0, 0, 0]));
    let listener = std::net::TcpListener::bind((bind, settings.port))
        .and_then(|l| l.set_nonblocking(true).map(|_| l))
        .and_then(tokio::net::TcpListener::from_std)
        .map_err(|e| format!("Cannot listen on port {}: {e}", settings.port))?;
    // The old listener goes only once the new port is held.
    shared.network.stop();
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let stop = CancellationToken::new();
    let state = LanState {
        app: App::from_shared(shared.clone()),
        stop: stop.clone(),
        ui: std::env::var_os("HENIA_UI_DIR").map(PathBuf::from),
    };
    let router = Router::new()
        .route("/ws", get(lan_upgrade))
        .route("/pair", post(pair))
        .fallback(get(ui_file))
        .with_state(state);
    let until = stop.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { until.cancelled().await })
            .await;
    });
    *lock(&shared.network.listening) = Some(Listening { addr, stop });
    Ok(())
}

pub(crate) fn save_settings(
    shared: &Arc<Shared>,
    settings: &NetworkSettings,
) -> Result<(), String> {
    apply(shared, settings)?;
    shared.store.set_json_setting(SETTINGS, settings)
}

pub(crate) fn start_pairing(shared: &Shared) -> Pairing {
    let random = u128::from_be_bytes(*uuid::Uuid::new_v4().as_bytes());
    let code = format!("{:06}", random % 1_000_000);
    let expires_at = shared.clock.now_ms() + CODE_LIFETIME.as_millis() as u64;
    *lock(&shared.network.code) = Some(Code {
        code: code.clone(),
        expires_at,
        wrong_tries: 0,
    });
    Pairing {
        url: shared
            .network
            .address()
            .map(|a| format!("{a}/?pair={code}")),
        code,
        expires_at,
    }
}

#[derive(Clone)]
struct LanState {
    app: Arc<App>,
    stop: CancellationToken,
    ui: Option<PathBuf>,
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    #[serde(default)]
    name: String,
}

#[derive(Serialize)]
struct Paired {
    device_id: String,
    token: String,
}

/// Exchanges the one-time code for a device token. A code works once, for five minutes,
/// and is dropped after five wrong tries.
async fn pair(State(state): State<LanState>, Json(request): Json<PairRequest>) -> Response {
    let shared = state.app.shared();
    let accepted = {
        let mut code = lock(&shared.network.code);
        match code.as_mut() {
            Some(c) if c.expires_at <= shared.clock.now_ms() => {
                *code = None;
                false
            }
            Some(c) if same(&c.code, request.code.trim()) => {
                *code = None;
                true
            }
            Some(c) => {
                c.wrong_tries += 1;
                if c.wrong_tries >= CODE_TRIES {
                    *code = None;
                }
                false
            }
            None => false,
        }
    };
    if !accepted {
        return (
            StatusCode::UNAUTHORIZED,
            "The code is wrong or no longer valid.",
        )
            .into_response();
    }
    let token = new_id() + &new_id();
    let device = StoredDevice {
        id: new_id(),
        name: match request.name.trim() {
            "" => "Phone".to_string(),
            name => name.chars().take(60).collect(),
        },
        token_sha256: sha256(&token),
        paired_at: shared.clock.now_ms(),
        last_seen: None,
    };
    let device_id = device.id.clone();
    let _guard = lock(&shared.network.devices);
    let mut devices = stored_devices(&shared.store);
    devices.push(device);
    if shared.store.set_json_setting(DEVICES, &devices).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    Json(Paired { device_id, token }).into_response()
}

async fn lan_upgrade(
    State(state): State<LanState>,
    Query(query): Query<std::collections::HashMap<String, String>>,
    upgrade: axum::extract::ws::WebSocketUpgrade,
) -> Response {
    let shared = state.app.shared();
    let Some(device_id) = query.get("token").and_then(|t| device_of(&shared, t)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let rights = Rights::Network { device_id };
    upgrade.on_upgrade(move |socket| server::connection(socket, state.app, rights, state.stop))
}

/// The built UI, read only from its folder: no `..`, no links, `index.html` for any page.
async fn ui_file(State(state): State<LanState>, uri: Uri) -> Response {
    let Some(root) = state.ui.as_deref().and_then(|r| r.canonicalize().ok()) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let relative = Path::new(uri.path().trim_start_matches('/'));
    if relative
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let plain = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
            && path.canonicalize().is_ok_and(|p| p.starts_with(&root))
    };
    let mut path = root.join(relative);
    if !plain(&path) {
        path = root.join("index.html");
        if !plain(&path) {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let kind = match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
    {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" | "webmanifest" => "application/json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    ([(header::CONTENT_TYPE, kind)], bytes).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_transport_never_expands_the_nested_phone_allowlist() {
        let wrap = |command| Command::SpaceCoreSend {
            space_id: "office".into(),
            connection_id: crate::new_id(),
            data: serde_json::to_string(&henia_protocol::ClientMessage { id: 1, command }).unwrap(),
        };
        assert!(network_may(&Command::GetLook));
        assert!(!network_may(&Command::SetLook {
            look: henia_protocol::Look {
                theme: "dark".into(),
                dark: "standard".into(),
                light: "standard".into(),
                bubble_dark: None,
                bubble_light: None,
            },
        }));
        // The evidence of a session, never the quality settings of a folder it names.
        let quality = |session_id: Option<&str>| Command::GetQuality {
            seen: None,
            project_path: "/p".into(),
            session_id: session_id.map(str::to_string),
        };
        assert!(network_may(&quality(Some("s"))));
        assert!(!network_may(&quality(None)));
        // A phone sees how a pull request stands and does nothing with it, in a workspace too.
        let look = Command::GetPullRequest {
            session_id: "s".into(),
            now: false,
        };
        assert!(network_may(&look) && network_may(&wrap(look)));
        for command in [
            Command::PreparePullRequest {
                session_id: "s".into(),
            },
            Command::SendPullRequest {
                session_id: "s".into(),
                send: henia_protocol::PullRequestSend {
                    repo: "acme/shop".into(),
                    from: "acme/shop".into(),
                    base: "main".into(),
                    head: "a1b2".into(),
                    branch: "fix".into(),
                    files: Vec::new(),
                    texts: Default::default(),
                    open: true,
                    draft: true,
                },
            },
            Command::FixPullRequest {
                session_id: "s".into(),
                what: henia_protocol::PullRequestFix::Ci,
            },
        ] {
            assert!(!network_may(&command) && !network_may(&wrap(command)));
        }
        assert!(network_may(&Command::ListSpaces));
        assert!(network_may(&Command::OpenSpaceRuntime {
            space_id: "office".into(),
            connection_id: crate::new_id()
        }));
        for command in [
            Command::ListSessions,
            Command::AnswerQuestion {
                session_id: "s".into(),
                question_id: "q".into(),
                answer: Some("yes".into()),
            },
            Command::ResolvePermission {
                session_id: "s".into(),
                request_id: "r".into(),
                decision: PermissionDecision::AllowOnce,
            },
            Command::ResolvePermission {
                session_id: "s".into(),
                request_id: "r".into(),
                decision: PermissionDecision::Deny,
            },
        ] {
            assert!(network_may(&wrap(command)));
        }
        // Notifications are the phone's business with this computer, never a workspace's.
        assert!(!network_may(&wrap(Command::SetPushSubscription {
            endpoint: None
        })));
        // The access mode is chosen in a workspace too; the model and engine are not.
        let mode = Command::SetPermissionMode {
            session_id: "s".into(),
            mode: henia_protocol::PermissionMode::FullAccess,
        };
        assert!(network_may(&mode) && network_may(&wrap(mode)));
        let model = Command::SetModel {
            session_id: "s".into(),
            provider_id: "p".into(),
            model: "m".into(),
        };
        assert!(!network_may(&wrap(model)));
        let recovery = Command::SetRemoteRecoveryKey {
            device_id: "own".into(),
            public_key: "key".into(),
        };
        assert!(!phone_session_may(&recovery));
        // The secret of a webhook, and what is done to the user's servers, stay here.
        for command in [
            Command::GetScheduleHook {
                schedule_id: "t".into(),
                renew: false,
            },
            Command::ListSshHosts,
            Command::CheckSshHost { host: "box".into() },
            Command::SshServer {
                space_id: "s".into(),
                action: henia_protocol::SshAction::Look,
            },
        ] {
            assert!(!network_may(&command) && !network_may(&wrap(command)));
        }
        assert!(!network_may(&recovery));
        for command in [
            recovery,
            Command::ListSpaces,
            Command::ListProviders,
            Command::SetBasePrompt { text: None },
            Command::CreateSession {
                project_path: ".".into(),
                agent_id: None,
                parent_id: None,
                target: None,
                group_id: None,
            },
            Command::ResolvePermission {
                session_id: "s".into(),
                request_id: "r".into(),
                decision: PermissionDecision::AllowAlways { prefix: None },
            },
            wrap(Command::ListSessions),
        ] {
            assert!(!network_may(&wrap(command)));
        }
        assert!(!network_may(&Command::SpaceCoreSend {
            space_id: "office".into(),
            connection_id: crate::new_id(),
            data: "invalid".into(),
        }));
    }

    #[test]
    fn phones_set_only_the_model_or_reasoning_option_to_a_listed_value() {
        let option = |id: &str, category: &str| henia_protocol::AgentOption {
            id: id.into(),
            name: id.into(),
            description: None,
            category: Some(category.into()),
            current: "a".into(),
            values: ["a", "b"]
                .map(|v| henia_protocol::AgentOptionValue {
                    value: v.into(),
                    name: v.into(),
                    description: None,
                })
                .to_vec(),
        };
        let options = [
            option("model", "model"),
            option("effort", "thought_level"),
            option("mode", "mode"),
            option("sandbox", "sandbox"),
        ];
        assert!(phone_option_may(&options, "model", "b"));
        assert!(phone_option_may(&options, "effort", "a"));
        assert!(!phone_option_may(&options, "model", "bypassPermissions"));
        assert!(!phone_option_may(&options, "mode", "b"));
        assert!(!phone_option_may(&options, "sandbox", "b"));
        assert!(!phone_option_may(&options, "missing", "a"));
    }

    #[test]
    fn phones_see_providers_without_their_address() {
        let provider = henia_protocol::ProviderInfo {
            id: "p".into(),
            name: "Local".into(),
            kind: henia_protocol::ProviderKind::OpenaiCompatible,
            base_url: "http://10.0.0.5:8080/v1".into(),
            has_api_key: true,
            extra_body: Some("{}".into()),
            role: henia_protocol::ProviderRole::Chat,
        };
        let henia_protocol::ResponseData::Providers { providers } =
            phone_view(henia_protocol::ResponseData::Providers {
                providers: vec![provider],
            })
        else {
            panic!("providers");
        };
        assert_eq!(providers[0].name, "Local");
        assert!(providers[0].base_url.is_empty() && providers[0].extra_body.is_none());
    }

    #[test]
    fn a_phone_sees_errors_without_addresses() {
        assert_eq!(
            phone_error("POST https://llm.internal:8443/v1/chat failed (401): see http://x/y."),
            "POST [address] failed (401): see [address]"
        );
        assert_eq!(phone_error("The model is busy."), "The model is busy.");
        let event = phone_event(henia_protocol::Event::Error {
            message: "wss://10.0.0.5/ws closed".into(),
        });
        assert!(
            matches!(event, henia_protocol::Event::Error { message } if message == "[address] closed")
        );
    }

    #[test]
    fn only_looking_sending_and_answering_once() {
        let id = || "s".to_string();
        assert!(network_may(&Command::ListSessions));
        assert!(network_may(&Command::SaveAttachment {
            session_id: id(),
            name: "photo.png".into(),
            data: "".into()
        }));
        assert!(network_may(&Command::SendMessage {
            session_id: id(),
            text: "hi".into(),
            delivery: None
        }));
        assert!(network_may(&Command::ResolvePermission {
            session_id: id(),
            request_id: id(),
            decision: PermissionDecision::AllowOnce
        }));
        assert!(!network_may(&Command::ResolvePermission {
            session_id: id(),
            request_id: id(),
            decision: PermissionDecision::AllowAlways { prefix: None }
        }));
        for mode in [
            henia_protocol::PermissionMode::Ask,
            henia_protocol::PermissionMode::Auto,
            henia_protocol::PermissionMode::AcceptEdits,
            henia_protocol::PermissionMode::Plan,
            henia_protocol::PermissionMode::FullAccess,
        ] {
            assert!(network_may(&Command::SetPermissionMode {
                session_id: id(),
                mode
            }));
        }
        // Changing what a mode may touch stays with the computer.
        assert!(!network_may(&Command::SetSessionRoots {
            session_id: id(),
            roots: vec![]
        }));
        // Choosing among what is set up is allowed; setting it up is not.
        assert!(network_may(&Command::ListProviders));
        assert!(network_may(&Command::SetModel {
            session_id: id(),
            provider_id: id(),
            model: id()
        }));
        assert!(network_may(&Command::SetAgentOption {
            session_id: id(),
            option_id: id(),
            value: id()
        }));
        assert!(network_may(&Command::ListEngineTargets {
            session_id: id(),
            evidence_id: None
        }));
        assert!(!network_may(&Command::SetModelsEnabled {
            provider_id: id(),
            models: None,
            enabled: true
        }));
        assert!(!network_may(&Command::TestProvider { provider_id: id() }));
        assert!(!network_may(&Command::ListProviderPresets));
        assert!(!network_may(&Command::StartPairing));
        assert!(network_may(&Command::StopAllHardware));
        assert!(network_may(&Command::SerialHistory {
            port: "COM3".into()
        }));
        assert!(!network_may(&Command::OpenSerial {
            port: "COM3".into(),
            baud: 9600
        }));
        assert!(!network_may(&Command::CloseSerial {
            port: "COM3".into()
        }));
        assert!(!network_may(&Command::WriteSerial {
            port: "COM3".into(),
            text: "on".into(),
            ending: henia_protocol::LineEnding::Lf,
            hex: false
        }));
        assert!(!network_may(&Command::SetBasePrompt { text: None }));
        assert!(!network_may(&Command::CaptureReview { session_id: id() }));
        assert!(!network_may(&Command::ReviewAction {
            session_id: id(),
            action: "click".into(),
            args: serde_json::Value::Null,
        }));
        for (action, may) in [("type", false), ("key", false), ("second_opinion", true)] {
            let command = Command::ReviewAction {
                session_id: id(),
                action: action.into(),
                args: serde_json::Value::Null,
            };
            assert_eq!(network_may(&command), may, "{action}");
        }
        for command in [
            Command::GetTelemetry,
            Command::GetTelemetrySent,
            Command::ResetTelemetryId,
            Command::SetTelemetryConsent {
                consent: henia_protocol::TelemetryConsent::On,
            },
            Command::RecordTelemetryEvent {
                name: "feature".into(),
                props: vec![],
            },
            Command::SetTelemetryPast { send: true },
            Command::GetTelemetryPast,
            Command::SendSupport {
                request: henia_protocol::SupportRequest {
                    diagnostics_id: None,
                    name: "Ann".into(),
                    email: "ann@example.test".into(),
                    message: "Hi".into(),
                    terms_version: "1".into(),
                    privacy_version: "1".into(),
                    images: vec![],
                },
            },
            Command::GetRemote,
            Command::SetRemote {
                settings: henia_protocol::RemoteSettings::default(),
            },
            Command::SpaceEdit {
                space_id: id(),
                project_path: "/project".into(),
                action: "write".into(),
                path: ".env".into(),
                data: Some("A=1".into()),
                expected_hash: None,
                create: true,
            },
            Command::StartRemotePairing,
            Command::RevokeRemoteDevice { device_id: id() },
            Command::ForkRemoteDevice {
                device_id: id(),
                public_key: id(),
                name: "Phone".into(),
            },
            Command::ForgetRemote,
            Command::GetMemory,
            Command::EnableMemory,
            Command::DisableMemory,
            Command::SetMemoryPrompt { text: None },
        ] {
            assert!(!network_may(&command), "{command:?}");
        }
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }
}
