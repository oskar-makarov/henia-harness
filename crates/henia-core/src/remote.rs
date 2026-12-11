//! Remote access through a relay (app.henia.site unless the user runs their own), see
//! docs/remote.md. Off by default.
//!
//! The computer keeps one outbound WebSocket to the relay. Each phone gets a channel on it,
//! encrypted end to end with Noise: `Noise_IK` for paired phones, `Noise_IKpsk2` with a
//! one-time secret from the QR code for pairing. The relay only copies frames. Decrypted,
//! a channel carries the same JSON protocol as the local and LAN WebSockets and runs through
//! the same `server::serve`, so a phone has exactly the LAN rights (`network_may`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use henia_protocol::{Event, RemoteDevice, RemotePairing, RemoteSettings, RemoteStatus};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::AUTHORIZATION;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::network::same;
use crate::server::{self, Rights};
use crate::store::Store;
use crate::{lock, App};

const SETTINGS: &str = "remote_settings";
const DEVICES: &str = "remote_devices";
/// The computer's id, relay secret and Noise key, in the keyring like provider keys.
const IDENTITY: &str = "henia-remote-access";
const PAIRING_LIFETIME: Duration = Duration::from_secs(5 * 60);
const PAIRING_TRIES: u32 = 5;
pub const NOISE_IK: &str = "Noise_IK_25519_AESGCM_SHA256";
pub const NOISE_PAIR: &str = "Noise_IKpsk2_25519_AESGCM_SHA256";
pub const PROLOGUE: &[u8] = b"henia-remote/1";
/// Plaintext bytes per Noise message: Noise allows 65535 with the 16-byte tag and our flag.
pub const CHUNK: usize = 65000;
/// A reassembled message larger than this ends the channel.
pub const MAX_MESSAGE: usize = 16 * 1024 * 1024;
/// A session is renewed (the phone handshakes again) after this long.
const SESSION_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const PING_EVERY: Duration = Duration::from_secs(30);
/// A phone that reconnects within this time raises no new notification.
const NOTIFY_AFTER: Duration = Duration::from_secs(10 * 60);

#[derive(Default)]
pub struct Remote {
    link: Mutex<Option<Link>>,
    pairing: Mutex<Option<Pending>>,
    /// Held across every read and write of the paired devices.
    devices: Mutex<()>,
    device_stops: Mutex<HashMap<String, CancellationToken>>,
    /// Open channels per device.
    online: Mutex<HashMap<String, usize>>,
    state: Mutex<LinkState>,
}

#[derive(Default, Clone)]
struct LinkState {
    online: bool,
    error: Option<String>,
}

struct Link {
    stop: CancellationToken,
    /// Text frames to the relay while connected.
    to_relay: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
}

struct Pending {
    secret: [u8; 32],
    expires_at: u64,
    wrong: u32,
}

#[derive(Clone, Serialize, Deserialize)]
struct Identity {
    computer_id: String,
    /// Proves to the relay that this computer owns `computer_id`.
    secret: String,
    private_key: String,
    public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredDevice {
    id: String,
    name: String,
    /// The phone's Noise static key, base64url.
    public_key: String,
    #[serde(default)]
    recovery_public_key: Option<String>,
    relay_token_sha256: String,
    paired_at: u64,
    last_seen: Option<u64>,
}

pub fn settings(store: &Store) -> RemoteSettings {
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

fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).expect("the system random generator");
    bytes
}

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn set_recovery_key(
    shared: &Shared,
    device_id: &str,
    public_key: &str,
) -> Result<(), String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(public_key)
        .map_err(|_| "Invalid recovery key.")?;
    if bytes.len() != 32 || bytes.iter().all(|byte| *byte == 0) || b64(&bytes) != public_key {
        return Err("Invalid recovery key.".into());
    }
    let _guard = lock(&shared.remote.devices);
    let mut devices = stored_devices(&shared.store);
    let device = devices
        .iter_mut()
        .find(|device| device.id == device_id)
        .ok_or("The device is no longer paired.")?;
    device.recovery_public_key = Some(public_key.into());
    shared.store.set_json_setting(DEVICES, &devices)
}

/// What the relay sees of a pairing secret.
pub fn pairing_tag(secret: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"henia-pair-tag");
    hasher.update(secret);
    b64(&hasher.finalize())
}

fn identity(shared: &Shared) -> Option<Identity> {
    shared
        .secrets
        .get(IDENTITY)
        .and_then(|text| serde_json::from_str(&text).ok())
}

fn identity_or_new(shared: &Shared) -> Result<Identity, String> {
    if let Some(identity) = identity(shared) {
        return Ok(identity);
    }
    let keys = snow::Builder::new(NOISE_IK.parse().map_err(|e| format!("{e}"))?)
        .generate_keypair()
        .map_err(|e| format!("Cannot make a key: {e}"))?;
    let identity = Identity {
        computer_id: b64(&random::<16>()),
        secret: b64(&random::<32>()),
        private_key: b64(&keys.private),
        public_key: b64(&keys.public),
    };
    let text = serde_json::to_string(&identity).map_err(|e| e.to_string())?;
    shared.secrets.set(IDENTITY, Some(&text))?;
    Ok(identity)
}

pub(crate) fn status(shared: &Shared) -> RemoteStatus {
    let state = lock(&shared.remote.state).clone();
    let online = lock(&shared.remote.online).clone();
    RemoteStatus {
        settings: settings(&shared.store),
        online: state.online,
        error: state.error,
        devices: stored_devices(&shared.store)
            .into_iter()
            .map(|d| RemoteDevice {
                online: online.get(&d.id).is_some_and(|n| *n > 0),
                id: d.id,
                name: d.name,
                paired_at: d.paired_at,
                last_seen: d.last_seen,
            })
            .collect(),
    }
}

fn changed(shared: &Shared) {
    let _ = shared.events.send((
        String::new(),
        Event::RemoteUpdated {
            status: status(shared),
        },
    ));
}

pub(crate) fn is_paired(shared: &Shared, device_id: &str) -> bool {
    stored_devices(&shared.store)
        .iter()
        .any(|d| d.id == device_id)
}

/// What ends a paired phone's sessions, or `None` when it is not paired (any more).
pub(crate) fn device_stop(shared: &Shared, device_id: &str) -> Option<CancellationToken> {
    let _guard = lock(&shared.remote.devices);
    if !is_paired(shared, device_id) {
        return None;
    }
    Some(
        lock(&shared.remote.device_stops)
            .entry(device_id.to_string())
            .or_default()
            .clone(),
    )
}

fn send_relay(shared: &Shared, message: serde_json::Value) {
    if let Some(link) = lock(&shared.remote.link).as_ref() {
        if let Some(tx) = lock(&link.to_relay).as_ref() {
            let _ = tx.send(message.to_string());
        }
    }
}

fn device_list(shared: &Shared) -> serde_json::Value {
    let list: Vec<_> = stored_devices(&shared.store)
        .into_iter()
        .map(|d| json!({ "device_id": d.id, "token_sha256": d.relay_token_sha256 }))
        .collect();
    json!({ "t": "devices", "list": list })
}

/// The relay's address must be HTTPS; plain HTTP only on this computer, for tests.
pub fn check_relay_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| {
            url.strip_prefix("http://").filter(|r| {
                let host = r.split(['/', ':']).next().unwrap_or_default();
                host == "127.0.0.1" || host == "localhost" || r.starts_with("[::1]")
            })
        })
        .ok_or("The relay address must start with https://")?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() || rest.trim_end_matches('/') != host || host.contains(['@', '?', '#', ' '])
    {
        return Err("The relay address must be like https://app.henia.site".into());
    }
    Ok(())
}

fn ws_url(relay_url: &str, computer_id: &str) -> String {
    let base = relay_url.trim_end_matches('/');
    let base = match base.strip_prefix("https://") {
        Some(rest) => format!("wss://{rest}"),
        None => format!("ws://{}", base.trim_start_matches("http://")),
    };
    format!("{base}/v1/host/{computer_id}")
}

/// Starts or stops the relay connection to match the settings.
pub(crate) fn apply(shared: &Arc<Shared>) -> Result<(), String> {
    if let Some(link) = lock(&shared.remote.link).take() {
        link.stop.cancel();
    }
    *lock(&shared.remote.state) = LinkState::default();
    let settings = settings(&shared.store);
    if !settings.enabled {
        *lock(&shared.remote.pairing) = None;
        return Ok(());
    }
    let identity = identity_or_new(shared)?;
    let stop = CancellationToken::new();
    let to_relay = Arc::new(Mutex::new(None));
    *lock(&shared.remote.link) = Some(Link {
        stop: stop.clone(),
        to_relay: to_relay.clone(),
    });
    tokio::spawn(run_link(
        shared.clone(),
        settings.relay_url,
        identity,
        stop,
        to_relay,
    ));
    Ok(())
}

pub(crate) fn save_settings(
    shared: &Arc<Shared>,
    new: RemoteSettings,
) -> Result<RemoteStatus, String> {
    check_relay_url(&new.relay_url)?;
    let old = settings(&shared.store);
    let relay_changed = old.relay_url.trim_end_matches('/') != new.relay_url.trim_end_matches('/');
    shared.store.set_json_setting(SETTINGS, &new)?;
    if relay_changed {
        // Paired phones belong to the old relay.
        let _guard = lock(&shared.remote.devices);
        shared
            .store
            .set_json_setting(DEVICES, &Vec::<StoredDevice>::new())?;
        for (_, stop) in lock(&shared.remote.device_stops).drain() {
            stop.cancel();
        }
    }
    if old.enabled != new.enabled || relay_changed {
        apply(shared)?;
    }
    changed(shared);
    Ok(status(shared))
}

pub(crate) fn start_pairing(shared: &Shared) -> Result<RemotePairing, String> {
    let settings = settings(&shared.store);
    if !settings.enabled {
        return Err("Turn on remote access first.".into());
    }
    let identity = identity(shared).ok_or("Remote access is not ready yet.")?;
    let secret = random::<32>();
    let expires_at = shared.clock.now_ms() + PAIRING_LIFETIME.as_millis() as u64;
    *lock(&shared.remote.pairing) = Some(Pending {
        secret,
        expires_at,
        wrong: 0,
    });
    send_relay(
        shared,
        json!({ "t": "pairing", "tag": pairing_tag(&secret), "expires_at": expires_at }),
    );
    Ok(RemotePairing {
        link: format!(
            "{}/#pair=1.{}.{}.{}",
            settings.relay_url.trim_end_matches('/'),
            identity.computer_id,
            identity.public_key,
            b64(&secret)
        ),
        expires_at,
    })
}

/// Gives a phone that came in with a passkey recovery key a device of its own, with the key it
/// just made. Restoring copies the saving phone's identity, so both would share one device id
/// and removing either in settings would end both. The original device stays as it is.
pub(crate) fn fork_device(
    shared: &Shared,
    from: &str,
    public_key: &str,
    name: &str,
) -> Result<(String, String), String> {
    let bytes = URL_SAFE_NO_PAD
        .decode(public_key)
        .map_err(|_| "Invalid device key.")?;
    if bytes.len() != 32 || bytes.iter().all(|byte| *byte == 0) || b64(&bytes) != public_key {
        return Err("Invalid device key.".into());
    }
    let token = b64(&random::<32>());
    let id = {
        let _guard = lock(&shared.remote.devices);
        let mut devices = stored_devices(&shared.store);
        let original = devices
            .iter()
            .find(|device| device.id == from)
            .ok_or("The device is no longer paired.")?;
        if devices.iter().any(|device| {
            same(&device.public_key, public_key)
                || device
                    .recovery_public_key
                    .as_deref()
                    .is_some_and(|recovery| same(recovery, public_key))
        }) {
            return Err("Invalid device key.".into());
        }
        let name = Some(name.trim().chars().take(60).collect::<String>())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| original.name.clone());
        let device = StoredDevice {
            id: b64(&random::<16>()),
            name,
            public_key: public_key.into(),
            recovery_public_key: None,
            relay_token_sha256: sha256_hex(token.as_bytes()),
            paired_at: shared.clock.now_ms(),
            last_seen: None,
        };
        let id = device.id.clone();
        devices.push(device);
        shared.store.set_json_setting(DEVICES, &devices)?;
        id
    };
    send_relay(shared, device_list(shared));
    changed(shared);
    Ok((id, token))
}

pub(crate) fn revoke(shared: &Shared, device_id: &str) -> Result<RemoteStatus, String> {
    {
        let _guard = lock(&shared.remote.devices);
        let mut devices = stored_devices(&shared.store);
        devices.retain(|d| d.id != device_id);
        shared.store.set_json_setting(DEVICES, &devices)?;
        if let Some(stop) = lock(&shared.remote.device_stops).remove(device_id) {
            stop.cancel();
        }
    }
    shared.store.set_push_subscription(device_id, None)?;
    send_relay(shared, json!({ "t": "revoke", "device_id": device_id }));
    changed(shared);
    Ok(status(shared))
}

/// Turns remote access off and deletes the keys, the phones and, when connected, what the
/// relay keeps.
pub(crate) async fn forget(shared: &Arc<Shared>) -> Result<RemoteStatus, String> {
    send_relay(shared, json!({ "t": "forget" }));
    // A moment for the relay to hear it before the connection closes.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut settings = settings(&shared.store);
    settings.enabled = false;
    shared.store.set_json_setting(SETTINGS, &settings)?;
    {
        let _guard = lock(&shared.remote.devices);
        shared
            .store
            .set_json_setting(DEVICES, &Vec::<StoredDevice>::new())?;
        for (_, stop) in lock(&shared.remote.device_stops).drain() {
            stop.cancel();
        }
    }
    for (device_id, _) in shared.store.push_subscriptions()? {
        shared.store.set_push_subscription(&device_id, None)?;
    }
    apply(shared)?;
    shared.secrets.set(IDENTITY, None)?;
    changed(shared);
    Ok(status(shared))
}

fn set_state(shared: &Shared, online: bool, error: Option<String>) {
    *lock(&shared.remote.state) = LinkState { online, error };
    changed(shared);
}

/// Keeps the connection to the relay until `stop`, reconnecting with growing pauses.
async fn run_link(
    shared: Arc<Shared>,
    relay_url: String,
    identity: Identity,
    stop: CancellationToken,
    to_relay: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut pause = Duration::from_secs(1);
    loop {
        let result = tokio::select! {
            r = connect_once(&shared, &relay_url, &identity, &stop, &to_relay) => r,
            _ = stop.cancelled() => return,
        };
        *lock(&to_relay) = None;
        match result {
            Ok(()) => pause = Duration::from_secs(1),
            Err(error) => set_state(&shared, false, Some(error)),
        }
        if stop.is_cancelled() {
            return;
        }
        if lock(&shared.remote.state).online {
            set_state(&shared, false, None);
        }
        // Jitter, so many computers do not come back at the same moment.
        let jitter = Duration::from_millis(u64::from(random::<2>()[0]) * 4);
        tokio::select! {
            _ = tokio::time::sleep(pause + jitter) => {}
            _ = stop.cancelled() => return,
        }
        pause = (pause * 2).min(Duration::from_secs(60));
    }
}

async fn connect_once(
    shared: &Arc<Shared>,
    relay_url: &str,
    identity: &Identity,
    stop: &CancellationToken,
    to_relay: &Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
) -> Result<(), String> {
    let mut request = ws_url(relay_url, &identity.computer_id)
        .into_client_request()
        .map_err(|e| format!("Bad relay address: {e}"))?;
    request.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {}", identity.secret)
            .parse()
            .map_err(|_| "Bad relay secret".to_string())?,
    );
    let (socket, _) = tokio::time::timeout(
        Duration::from_secs(20),
        tokio_tungstenite::connect_async(request),
    )
    .await
    .map_err(|_| "The relay did not answer.".to_string())?
    .map_err(|e| format!("Cannot reach the relay: {e}"))?;
    let (mut sink, mut stream) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    *lock(to_relay) = Some(tx.clone());
    let _ = tx.send(device_list(shared).to_string());
    if let Some(p) = lock(&shared.remote.pairing).as_ref() {
        if p.expires_at > shared.clock.now_ms() {
            let _ = tx.send(
                json!({ "t": "pairing", "tag": pairing_tag(&p.secret), "expires_at": p.expires_at })
                    .to_string(),
            );
        }
    }
    set_state(shared, true, None);

    let private_key = URL_SAFE_NO_PAD
        .decode(&identity.private_key)
        .map_err(|_| "Bad key".to_string())?;
    let app = App::from_shared(shared.clone());
    let mut channels: HashMap<String, mpsc::UnboundedSender<Vec<u8>>> = HashMap::new();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut last_received = tokio::time::Instant::now();
    let ended = CancellationToken::new();
    let _ended_guard = ended.clone().drop_guard();
    loop {
        tokio::select! {
            _ = stop.cancelled() => return Ok(()),
            _ = ping.tick() => {
                if last_received.elapsed() > PING_EVERY * 3 {
                    return Err("The relay stopped responding. Reconnecting.".into());
                }
                if sink.send(Message::Text("ping".into())).await.is_err() {
                    return Err("The relay connection dropped.".into());
                }
            }
            out = rx.recv() => {
                let Some(text) = out else { return Ok(()) };
                if sink.send(Message::Text(text.into())).await.is_err() {
                    return Err("The relay connection dropped.".into());
                }
            }
            message = stream.next() => {
                last_received = tokio::time::Instant::now();
                let text = match message {
                    Some(Ok(Message::Text(text))) => text.to_string(),
                    Some(Ok(Message::Close(frame))) => {
                        return Err(match frame {
                            Some(f) if u16::from(f.code) == 4409 => "Another Henia took over this computer's relay connection.".into(),
                            Some(f) => format!("The relay closed the connection: {}", f.reason),
                            None => "The relay closed the connection.".into(),
                        });
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(format!("The relay connection dropped: {e}")),
                    None => return Err("The relay connection dropped.".into()),
                };
                if text == "pong" {
                    continue;
                }
                let Ok(frame) = serde_json::from_str::<serde_json::Value>(&text) else { continue };
                let ch = frame["ch"].as_str().unwrap_or_default().to_string();
                match frame["t"].as_str() {
                    Some("open") if !ch.is_empty() => {
                        let kind = if frame["pairing"].as_bool() == Some(true) {
                            Kind::Pairing
                        } else if let Some(device_id) = frame["device_id"].as_str() {
                            Kind::Device(device_id.to_string())
                        } else {
                            continue;
                        };
                        let (frames_tx, frames_rx) = mpsc::unbounded_channel();
                        channels.insert(ch.clone(), frames_tx);
                        tokio::spawn(run_channel(Channel {
                            shared: shared.clone(),
                            app: app.clone(),
                            ch,
                            kind,
                            private_key: private_key.clone(),
                            frames: frames_rx,
                            relay: tx.clone(),
                            ended: ended.clone(),
                        }));
                    }
                    Some("data") => {
                        let Some(sender) = channels.get(&ch) else { continue };
                        if let Some(bytes) = frame["d"].as_str().and_then(|d| STANDARD.decode(d).ok()) {
                            let _ = sender.send(bytes);
                        }
                    }
                    Some("close") => {
                        channels.remove(&ch);
                    }
                    _ => {}
                }
                channels.retain(|_, s| !s.is_closed());
            }
        }
    }
}

enum Kind {
    Pairing,
    Device(String),
}

struct Channel {
    shared: Arc<Shared>,
    app: Arc<App>,
    ch: String,
    kind: Kind,
    private_key: Vec<u8>,
    frames: mpsc::UnboundedReceiver<Vec<u8>>,
    relay: mpsc::UnboundedSender<String>,
    /// Fires when the relay connection ends.
    ended: CancellationToken,
}

impl Channel {
    fn send(&self, bytes: &[u8]) {
        let _ = self
            .relay
            .send(json!({ "t": "data", "ch": self.ch, "d": STANDARD.encode(bytes) }).to_string());
    }

    fn close(&self) {
        let _ = self
            .relay
            .send(json!({ "t": "close", "ch": self.ch }).to_string());
    }
}

async fn run_channel(mut channel: Channel) {
    let first = tokio::select! {
        f = channel.frames.recv() => f,
        _ = channel.ended.cancelled() => None,
        _ = tokio::time::sleep(Duration::from_secs(30)) => None,
    };
    if let Some(first) = first {
        match channel.kind {
            Kind::Pairing => pair(&channel, &first),
            Kind::Device(ref device_id) => {
                let device_id = device_id.clone();
                if let Some((transport, recovered)) = handshake(&channel, &device_id, &first) {
                    session(&mut channel, device_id, recovered, transport).await;
                }
            }
        }
    }
    channel.close();
}

/// The pairing handshake: only a phone that saw the QR code knows the secret.
fn pair(channel: &Channel, first: &[u8]) {
    let shared = &channel.shared;
    let secret = {
        let mut pending = lock(&shared.remote.pairing);
        match pending.as_ref() {
            Some(p) if p.expires_at > shared.clock.now_ms() => p.secret,
            _ => {
                *pending = None;
                return;
            }
        }
    };
    let responder = (|| {
        snow::Builder::new(NOISE_PAIR.parse().ok()?)
            .local_private_key(&channel.private_key)
            .ok()?
            .psk(2, &secret)
            .ok()?
            .prologue(PROLOGUE)
            .ok()?
            .build_responder()
            .ok()
    })();
    let Some(mut noise) = responder else { return };
    let mut payload = vec![0u8; 65535];
    let read = noise.read_message(first, &mut payload);
    let (Ok(n), Some(public_key)) = (read, noise.get_remote_static().map(b64)) else {
        let mut pending = lock(&shared.remote.pairing);
        if let Some(p) = pending.as_mut() {
            p.wrong += 1;
            if p.wrong >= PAIRING_TRIES {
                *pending = None;
                send_relay(shared, json!({ "t": "pairing_closed" }));
            }
        }
        return;
    };
    // The secret works once.
    if lock(&shared.remote.pairing).take().is_none() {
        return;
    }
    let name = serde_json::from_slice::<serde_json::Value>(&payload[..n])
        .ok()
        .and_then(|v| v["name"].as_str().map(str::to_string))
        .map(|n| n.trim().chars().take(60).collect::<String>())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Phone".to_string());
    let token = b64(&random::<32>());
    let device = StoredDevice {
        id: b64(&random::<16>()),
        name,
        public_key,
        recovery_public_key: None,
        relay_token_sha256: sha256_hex(token.as_bytes()),
        paired_at: shared.clock.now_ms(),
        last_seen: None,
    };
    let reply = json!({ "device_id": device.id, "token": token }).to_string();
    let mut message = vec![0u8; 65535];
    let Ok(n) = noise.write_message(reply.as_bytes(), &mut message) else {
        return;
    };
    {
        let _guard = lock(&shared.remote.devices);
        let mut devices = stored_devices(&shared.store);
        // The same phone pairing again replaces its old entry.
        devices.retain(|d| d.public_key != device.public_key);
        devices.push(device);
        if shared.store.set_json_setting(DEVICES, &devices).is_err() {
            return;
        }
    }
    send_relay(shared, device_list(shared));
    send_relay(shared, json!({ "t": "pairing_closed" }));
    channel.send(&message[..n]);
    changed(shared);
}

/// The session handshake of a paired phone: its static key must be the one it paired with,
/// or its passkey recovery key; the flag says it was the recovery key.
fn handshake(
    channel: &Channel,
    device_id: &str,
    first: &[u8],
) -> Option<(snow::TransportState, bool)> {
    let expected = stored_devices(&channel.shared.store)
        .into_iter()
        .find(|d| d.id == device_id)?;
    let mut noise = snow::Builder::new(NOISE_IK.parse().ok()?)
        .local_private_key(&channel.private_key)
        .ok()?
        .prologue(PROLOGUE)
        .ok()?
        .build_responder()
        .ok()?;
    let mut payload = vec![0u8; 65535];
    noise.read_message(first, &mut payload).ok()?;
    let key = noise.get_remote_static().map(b64)?;
    let recovered = !same(&key, &expected.public_key);
    if recovered
        && !expected
            .recovery_public_key
            .as_deref()
            .is_some_and(|recovery| same(&key, recovery))
    {
        return None;
    }
    let mut message = vec![0u8; 256];
    let n = noise.write_message(&[], &mut message).ok()?;
    channel.send(&message[..n]);
    Some((noise.into_transport_mode().ok()?, recovered))
}

/// Splits a message into Noise payloads: a leading 0 means more follows, 1 the last part.
pub fn chunks(text: &[u8]) -> Vec<Vec<u8>> {
    let mut parts: Vec<Vec<u8>> = text
        .chunks(CHUNK)
        .map(|c| {
            let mut part = Vec::with_capacity(c.len() + 1);
            part.push(0);
            part.extend_from_slice(c);
            part
        })
        .collect();
    if parts.is_empty() {
        parts.push(vec![0]);
    }
    if let Some(last) = parts.last_mut() {
        last[0] = 1;
    }
    parts
}

async fn session(
    channel: &mut Channel,
    device_id: String,
    recovered: bool,
    mut noise: snow::TransportState,
) {
    let shared = channel.shared.clone();
    let Some(stop) = device_stop(&shared, &device_id) else {
        return;
    };
    let now = shared.clock.now_ms();
    let (name, seen) = {
        let _guard = lock(&shared.remote.devices);
        let mut devices = stored_devices(&shared.store);
        let Some(device) = devices.iter_mut().find(|d| d.id == device_id) else {
            return;
        };
        let seen = device.last_seen.replace(now);
        let name = device.name.clone();
        let _ = shared.store.set_json_setting(DEVICES, &devices);
        (name, seen)
    };
    let was_online = {
        let mut online = lock(&shared.remote.online);
        let n = online.entry(device_id.clone()).or_default();
        *n += 1;
        *n > 1
    };
    // Phones reconnect often: notify only when it was away for a while.
    let away = seen.is_none_or(|s| now.saturating_sub(s) >= NOTIFY_AFTER.as_millis() as u64);
    if settings(&shared.store).notify_connect && away && !was_online {
        let _ = shared
            .events
            .send((String::new(), Event::RemoteDeviceConnected { name }));
    }
    changed(&shared);

    let (in_tx, in_rx) = mpsc::unbounded_channel::<String>();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
    let done = CancellationToken::new();
    let serving = tokio::spawn(server::serve(
        Box::pin(tokio_stream_from(in_rx)),
        out_tx,
        channel.app.clone(),
        Rights::Remote {
            device_id: device_id.clone(),
            recovered,
        },
        done.clone(),
    ));
    let mut partial: Vec<u8> = Vec::new();
    let mut buffer = vec![0u8; 65535];
    let expires = tokio::time::sleep(SESSION_LIFETIME);
    tokio::pin!(expires);
    loop {
        tokio::select! {
            _ = &mut expires => break,
            _ = stop.cancelled() => break,
            _ = channel.ended.cancelled() => break,
            frame = channel.frames.recv() => {
                let Some(frame) = frame else { break };
                // A replayed, reordered or forged frame does not decrypt: the channel ends.
                let Ok(n) = noise.read_message(&frame, &mut buffer) else { break };
                if n == 0 || partial.len() + n > MAX_MESSAGE {
                    break;
                }
                partial.extend_from_slice(&buffer[1..n]);
                if buffer[0] == 1 {
                    let Ok(text) = String::from_utf8(std::mem::take(&mut partial)) else { break };
                    if in_tx.send(text).is_err() {
                        break;
                    }
                }
            }
            out = out_rx.recv() => {
                let Some(text) = out else { break };
                let mut failed = false;
                for part in chunks(text.as_bytes()) {
                    match noise.write_message(&part, &mut buffer) {
                        Ok(n) => channel.send(&buffer[..n]),
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    break;
                }
            }
        }
    }
    done.cancel();
    let _ = serving.await;
    {
        let mut online = lock(&shared.remote.online);
        if let Some(n) = online.get_mut(&device_id) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                online.remove(&device_id);
            }
        }
    }
    {
        let _guard = lock(&shared.remote.devices);
        let mut devices = stored_devices(&shared.store);
        if let Some(device) = devices.iter_mut().find(|d| d.id == device_id) {
            device.last_seen = Some(shared.clock.now_ms());
            let _ = shared.store.set_json_setting(DEVICES, &devices);
        }
    }
    changed(&shared);
}

fn tokio_stream_from(
    mut rx: mpsc::UnboundedReceiver<String>,
) -> impl futures_util::Stream<Item = String> + Send {
    futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_addresses() {
        assert!(check_relay_url("https://app.henia.site").is_ok());
        assert!(check_relay_url("https://relay.example.org/").is_ok());
        assert!(check_relay_url("http://127.0.0.1:8787").is_ok());
        assert!(check_relay_url("http://localhost:8787").is_ok());
        assert!(check_relay_url("http://app.henia.site").is_err());
        assert!(check_relay_url("ftp://x").is_err());
        assert!(check_relay_url("https://").is_err());
        assert!(check_relay_url("https://a.b/path").is_err());
        assert!(check_relay_url("https://user@a.b").is_err());
        assert_eq!(
            ws_url("https://app.henia.site/", "abc"),
            "wss://app.henia.site/v1/host/abc"
        );
        assert_eq!(
            ws_url("http://127.0.0.1:8787", "abc"),
            "ws://127.0.0.1:8787/v1/host/abc"
        );
    }

    #[test]
    fn chunks_mark_the_last_part() {
        assert_eq!(chunks(b""), vec![vec![1]]);
        assert_eq!(chunks(b"ab"), vec![vec![1, b'a', b'b']]);
        let long = vec![b'x'; CHUNK + 5];
        let parts = chunks(&long);
        assert_eq!(parts.len(), 2);
        assert_eq!((parts[0][0], parts[0].len()), (0, CHUNK + 1));
        assert_eq!((parts[1][0], parts[1].len()), (1, 6));
    }

    #[test]
    fn tls_to_the_relay_has_a_crypto_provider() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let roots = rustls::RootCertStore::empty();
        let _ = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
    }

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Fixed keys and messages of both handshakes, written for the phone app's tests
    /// (apps/desktop/ui/src/remote/noise.fixture.json) so the two sides cannot drift apart.
    /// `HENIA_WRITE_FIXTURE=1` writes it, otherwise it must match.
    #[test]
    fn noise_fixture_for_the_phone() {
        let key = |n: u8| -> Vec<u8> {
            (0..32u8)
                .map(|i| i.wrapping_mul(7).wrapping_add(n))
                .collect()
        };
        let public = |private: &[u8]| -> Vec<u8> {
            // A responder built with the private key reports the matching public key to its peer;
            // simpler: derive with the resolver.
            let resolver = snow::resolvers::DefaultResolver;
            use snow::resolvers::CryptoResolver;
            let mut dh = resolver
                .resolve_dh(&snow::params::DHChoice::Curve25519)
                .unwrap();
            dh.set(private);
            dh.pubkey().to_vec()
        };
        let phone = key(1);
        let computer = key(2);
        let phone_e = key(3);
        let computer_e = key(4);
        let psk = [9u8; 32];
        let mut cases = Vec::new();
        for (pattern, with_psk) in [(NOISE_IK, false), (NOISE_PAIR, true)] {
            let computer_pub = public(&computer);
            let mut b = snow::Builder::new(pattern.parse().unwrap())
                .local_private_key(&phone)
                .unwrap()
                .remote_public_key(&computer_pub)
                .unwrap()
                .prologue(PROLOGUE)
                .unwrap()
                .fixed_ephemeral_key_for_testing_only(&phone_e);
            if with_psk {
                b = b.psk(2, &psk).unwrap();
            }
            let mut i = b.build_initiator().unwrap();
            let mut b = snow::Builder::new(pattern.parse().unwrap())
                .local_private_key(&computer)
                .unwrap()
                .prologue(PROLOGUE)
                .unwrap()
                .fixed_ephemeral_key_for_testing_only(&computer_e);
            if with_psk {
                b = b.psk(2, &psk).unwrap();
            }
            let mut r = b.build_responder().unwrap();
            let mut buf = [0u8; 1024];
            let mut out = [0u8; 1024];
            let n = i.write_message(b"hello", &mut buf).unwrap();
            let msg1 = buf[..n].to_vec();
            r.read_message(&msg1, &mut out).unwrap();
            let n = r.write_message(b"world", &mut buf).unwrap();
            let msg2 = buf[..n].to_vec();
            i.read_message(&msg2, &mut out).unwrap();
            let mut i = i.into_transport_mode().unwrap();
            let mut r = r.into_transport_mode().unwrap();
            let n = i.write_message(b"\x01ping", &mut buf).unwrap();
            let t1 = buf[..n].to_vec();
            r.read_message(&t1, &mut out).unwrap();
            let n = r.write_message(b"\x01pong", &mut buf).unwrap();
            let t2 = buf[..n].to_vec();
            let n = r.write_message(b"\x01pong", &mut buf).unwrap();
            let t3 = buf[..n].to_vec();
            cases.push(serde_json::json!({
                "pattern": pattern,
                "psk": if with_psk { hex(&psk) } else { String::new() },
                "msg1": hex(&msg1), "msg2": hex(&msg2),
                "phone_to_computer": hex(&t1),
                "computer_to_phone": [hex(&t2), hex(&t3)],
            }));
        }
        let fixture = serde_json::json!({
            "prologue": hex(PROLOGUE),
            "phone": { "private": hex(&phone), "public": hex(&public(&phone)) },
            "phone_ephemeral": { "private": hex(&phone_e), "public": hex(&public(&phone_e)) },
            "computer": { "private": hex(&computer), "public": hex(&public(&computer)) },
            "cases": cases,
        });
        let text = serde_json::to_string_pretty(&fixture).unwrap() + "\n";
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/ui/src/remote/noise.fixture.json");
        if std::env::var_os("HENIA_WRITE_FIXTURE").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &text).unwrap();
        }
        let saved = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert_eq!(
            saved, text,
            "run with HENIA_WRITE_FIXTURE=1 to update the fixture"
        );
    }
}
