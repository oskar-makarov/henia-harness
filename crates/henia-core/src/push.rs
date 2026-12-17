//! Web Push to the phones of remote access. The computer itself calls the phone's push
//! service with its own VAPID key (RFC 8292) and no payload, so nothing about the work
//! leaves the computer: the phone app's service worker shows a fixed text.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine as _;
use henia_protocol::{Event, SessionInfo, TurnEnd};
use rusqlite::params;
use serde_json::json;

use crate::app::Shared;
use crate::lock;
use crate::store::Store;

const KEY_FILE: &str = "push-vapid.key";
/// Who sends, as push services ask for it. Not the owner's address.
const SUBJECT: &str = "https://app.henia.site";
/// Seconds between two notifications that someone is waiting.
const ASKING_GAP_MS: u64 = 10_000;
/// Seconds without any notification before "a turn ended" is worth one.
const DONE_GAP_MS: u64 = 60_000;

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS push_subscriptions (
    device_id TEXT PRIMARY KEY, endpoint TEXT NOT NULL UNIQUE);
";

/// When notifications last went out.
#[derive(Default)]
pub(crate) struct Push {
    sent: Mutex<Sent>,
}

#[derive(Default)]
struct Sent {
    asking: Option<u64>,
    any: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Reason {
    Asking,
    Done,
}

impl Push {
    fn due(&self, reason: Reason, now: u64) -> bool {
        let mut sent = lock(&self.sent);
        let (last, gap) = match reason {
            Reason::Asking => (sent.asking, ASKING_GAP_MS),
            Reason::Done => (sent.any, DONE_GAP_MS),
        };
        if last.is_some_and(|last| now.saturating_sub(last) < gap) {
            return false;
        }
        if reason == Reason::Asking {
            sent.asking = Some(now);
        }
        sent.any = Some(now);
        true
    }
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Push error: {e}")
}

impl Store {
    pub(crate) fn push_subscriptions(&self) -> Result<Vec<(String, String)>, String> {
        let conn = lock(&self.conn);
        let mut statement = conn
            .prepare("SELECT device_id, endpoint FROM push_subscriptions")
            .map_err(err)?;
        let rows = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(err)
    }

    /// `None` forgets the device. An address belongs to one device only.
    pub(crate) fn set_push_subscription(
        &self,
        device_id: &str,
        endpoint: Option<&str>,
    ) -> Result<(), String> {
        let conn = lock(&self.conn);
        conn.execute(
            "DELETE FROM push_subscriptions WHERE device_id = ?1 OR endpoint = ?2",
            params![device_id, endpoint],
        )
        .map_err(err)?;
        if let Some(endpoint) = endpoint {
            conn.execute(
                "INSERT INTO push_subscriptions (device_id, endpoint) VALUES (?1, ?2)",
                params![device_id, endpoint],
            )
            .map_err(err)?;
        }
        Ok(())
    }

    fn drop_push_endpoint(&self, endpoint: &str) -> Result<(), String> {
        lock(&self.conn)
            .execute(
                "DELETE FROM push_subscriptions WHERE endpoint = ?1",
                params![endpoint],
            )
            .map_err(err)?;
        Ok(())
    }
}

/// The address comes from a phone and the computer calls it, so only the push services
/// browsers use are taken.
fn allowed_endpoint(endpoint: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(endpoint) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    endpoint.len() <= 2048
        && url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && (host == "fcm.googleapis.com"
            || host == "updates.push.services.mozilla.com"
            || host.ends_with(".push.apple.com")
            || host.ends_with(".notify.windows.com"))
}

pub(crate) fn subscribe(
    shared: &Shared,
    device_id: &str,
    endpoint: Option<&str>,
) -> Result<(), String> {
    if endpoint.is_some_and(|e| !allowed_endpoint(e)) {
        return Err("This is not the address of a push service Henia knows.".into());
    }
    shared.store.set_push_subscription(device_id, endpoint)
}

/// The VAPID key of this computer, made on first use and kept in the data folder.
fn key(data_dir: &Path) -> Result<EcdsaKeyPair, String> {
    let path = data_dir.join(KEY_FILE);
    if !path.exists() {
        let document =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                .map_err(err)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        match options.open(&path) {
            Ok(mut file) => file.write_all(document.as_ref()).map_err(err)?,
            // Another connection made it meanwhile.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(err(e)),
        }
    }
    let bytes = std::fs::read(&path).map_err(err)?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes).map_err(err)
}

pub(crate) fn public_key(data_dir: &Path) -> Result<String, String> {
    Ok(B64.encode(key(data_dir)?.public_key().as_ref()))
}

/// The `Authorization` header of one push: a JWT signed ES256 for the service's origin.
fn authorization(key: &EcdsaKeyPair, endpoint: &str, now_secs: u64) -> Result<String, String> {
    let origin = reqwest::Url::parse(endpoint)
        .map_err(err)?
        .origin()
        .ascii_serialization();
    let header = B64.encode(json!({ "typ": "JWT", "alg": "ES256" }).to_string());
    let claims = B64
        .encode(json!({ "aud": origin, "exp": now_secs + 12 * 3600, "sub": SUBJECT }).to_string());
    let signed = format!("{header}.{claims}");
    let signature = key
        .sign(&SystemRandom::new(), signed.as_bytes())
        .map_err(err)?;
    Ok(format!(
        "vapid t={signed}.{}, k={}",
        B64.encode(signature.as_ref()),
        B64.encode(key.public_key().as_ref())
    ))
}

/// One empty push. A service that says the subscription is gone ends it.
async fn deliver(
    store: &Store,
    key: &EcdsaKeyPair,
    endpoint: &str,
    now_secs: u64,
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(err)?;
    let response = client
        .post(endpoint)
        .header("Authorization", authorization(key, endpoint, now_secs)?)
        .header("TTL", "86400")
        .header("Urgency", "high")
        // Notifications still undelivered collapse into one.
        .header("Topic", "henia")
        .header("Content-Length", "0")
        .send()
        .await
        .map_err(|e| err(e.without_url()))?;
    match response.status().as_u16() {
        404 | 410 => store.drop_push_endpoint(endpoint),
        status if status < 300 => Ok(()),
        status => Err(format!("The push service answered {status}.")),
    }
}

fn reason(info: &SessionInfo, event: &Event) -> Option<Reason> {
    match event {
        Event::QuestionAsked { .. } | Event::PermissionRequested { .. } => Some(Reason::Asking),
        // Children report to their parent, and a stop is the owner's own doing.
        Event::TurnFinished { reason, .. }
            if info.parent_id.is_none() && *reason != TurnEnd::Stopped =>
        {
            Some(Reason::Done)
        }
        _ => None,
    }
}

/// Session events that may wake the phones as they are sent. A question is not one: it is
/// sent again when it changes, so only asking it wakes them.
pub(crate) fn concerns(event: &Event) -> bool {
    matches!(
        event,
        Event::PermissionRequested { .. } | Event::TurnFinished { .. }
    )
}

pub(crate) fn on_event(shared: &Arc<Shared>, info: &SessionInfo, event: &Event) {
    if let Some(reason) = reason(info, event) {
        wake(shared, reason);
    }
}

/// Whether a message of a workspace's core says an agent there waits for the owner. Its
/// ended turns are left out: what they belong to is not known here.
fn asks_in_workspace(data: &str) -> bool {
    if !data.contains("PermissionRequested") && !data.contains("QuestionAsked") {
        return false;
    }
    serde_json::from_str::<serde_json::Value>(data).is_ok_and(|message| {
        message["kind"] == "event"
            && matches!(
                message["event"]["type"].as_str(),
                Some("PermissionRequested" | "QuestionAsked")
            )
    })
}

/// Wakes the phones for questions asked in a workspace. This computer hears of them only
/// while it is connected to that workspace.
pub(crate) async fn watch_workspaces(
    shared: std::sync::Weak<Shared>,
    mut events: tokio::sync::broadcast::Receiver<(String, Event)>,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let asking = match events.recv().await {
            Ok((_, Event::SpaceCoreMessage { data, .. })) => asks_in_workspace(&data),
            Ok(_) | Err(RecvError::Lagged(_)) => false,
            Err(RecvError::Closed) => return,
        };
        if asking {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            wake(&shared, Reason::Asking);
        }
    }
}

fn wake(shared: &Arc<Shared>, reason: Reason) {
    let devices: Vec<_> = shared
        .store
        .push_subscriptions()
        .unwrap_or_default()
        .into_iter()
        .filter(|(device, endpoint)| {
            crate::remote::is_paired(shared, device) && allowed_endpoint(endpoint)
        })
        .collect();
    let now = shared.clock.now_ms();
    if devices.is_empty()
        || !crate::remote::settings(&shared.store).enabled
        || !shared.push.due(reason, now)
    {
        return;
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let shared = shared.clone();
    runtime.spawn(async move {
        let Ok(key) = key(&shared.data_dir) else {
            return;
        };
        for (_, endpoint) in devices {
            // A push that fails is not retried: the question stays on the screen anyway.
            let _ = deliver(&shared.store, &key, &endpoint, now / 1000).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{UnparsedPublicKey, ECDSA_P256_SHA256_FIXED};

    #[test]
    fn a_workspace_wakes_the_phone_only_when_it_asks() {
        for kind in ["PermissionRequested", "QuestionAsked"] {
            assert!(asks_in_workspace(
                &json!({"kind":"event","session_id":"s","event":{"type":kind}}).to_string()
            ));
        }
        for data in [
            json!({"kind":"event","event":{"type":"TextDelta","text":"QuestionAsked"}}),
            json!({"kind":"response","id":1,"result":{"type":"PermissionRequested"}}),
            json!({"kind":"event","event":{"type":"TurnFinished"}}),
        ] {
            assert!(!asks_in_workspace(&data.to_string()), "{data}");
        }
        assert!(!asks_in_workspace("QuestionAsked, not JSON"));
    }

    #[test]
    fn a_workspace_question_is_recognized_as_the_core_writes_it() {
        let wire = serde_json::to_string(&henia_protocol::ServerMessage::Event {
            session_id: "s".into(),
            event: Box::new(Event::QuestionAsked {
                question: henia_protocol::OwnerQuestion {
                    id: "q".into(),
                    call_id: "c".into(),
                    question: "Which one?".into(),
                    options: Vec::new(),
                    wait: false,
                    draft: None,
                    created_at: 1,
                },
            }),
        })
        .unwrap();
        assert!(asks_in_workspace(&wire), "{wire}");
    }

    #[test]
    fn only_known_push_services_are_called() {
        for endpoint in [
            "https://web.push.apple.com/QOaS",
            "https://fcm.googleapis.com/fcm/send/abc",
            "https://updates.push.services.mozilla.com/wpush/v2/abc",
            "https://wns2-par02p.notify.windows.com/w/?token=abc",
        ] {
            assert!(allowed_endpoint(endpoint), "{endpoint}");
        }
        for endpoint in [
            "http://web.push.apple.com/a",
            "https://push.apple.com.evil.example/a",
            "https://127.0.0.1/a",
            "https://fcm.googleapis.com:8443/a",
            "https://user@fcm.googleapis.com/a",
            "not an address",
        ] {
            assert!(!allowed_endpoint(endpoint), "{endpoint}");
        }
    }

    #[test]
    fn the_key_stays_and_the_jwt_is_signed_for_the_services_origin() {
        let dir = tempfile::tempdir().unwrap();
        let public = public_key(dir.path()).unwrap();
        assert_eq!(public, public_key(dir.path()).unwrap());
        let raw = B64.decode(&public).unwrap();
        assert_eq!((raw.len(), raw[0]), (65, 4));

        let key = key(dir.path()).unwrap();
        let header = authorization(&key, "https://web.push.apple.com/QOaS", 1000).unwrap();
        let (token, k) = header
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        assert_eq!(k, public);
        let parts: Vec<&str> = token.split('.').collect();
        let claims: serde_json::Value =
            serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://web.push.apple.com");
        assert_eq!(claims["exp"], 1000 + 12 * 3600);
        assert_eq!(claims["sub"], SUBJECT);
        let signature = B64.decode(parts[2]).unwrap();
        assert_eq!(signature.len(), 64);
        UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, raw)
            .verify(format!("{}.{}", parts[0], parts[1]).as_bytes(), &signature)
            .unwrap();
    }

    #[test]
    fn notifications_are_not_sent_too_often() {
        let push = Push::default();
        assert!(push.due(Reason::Asking, 1_000));
        assert!(!push.due(Reason::Asking, 5_000));
        assert!(!push.due(Reason::Done, 30_000));
        assert!(push.due(Reason::Asking, 30_000));
        assert!(push.due(Reason::Done, 100_000));
        // A finished turn never silences a question.
        assert!(push.due(Reason::Asking, 100_001));
    }

    #[tokio::test]
    async fn a_gone_subscription_is_forgotten() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = axum::Router::new()
            .route(
                "/gone",
                axum::routing::post(|| async { axum::http::StatusCode::GONE }),
            )
            .route(
                "/ok",
                axum::routing::post(|headers: axum::http::HeaderMap| async move {
                    let signed = headers
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| v.starts_with("vapid t="));
                    if signed && headers.contains_key("ttl") {
                        axum::http::StatusCode::CREATED
                    } else {
                        axum::http::StatusCode::FORBIDDEN
                    }
                }),
            );
        tokio::spawn(async move { axum::serve(listener, router).await });
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("henia.db")).unwrap();
        let key = key(dir.path()).unwrap();
        let (gone, ok) = (
            format!("http://{address}/gone"),
            format!("http://{address}/ok"),
        );
        store.set_push_subscription("a", Some(&gone)).unwrap();
        store.set_push_subscription("b", Some(&ok)).unwrap();
        deliver(&store, &key, &gone, 0).await.unwrap();
        deliver(&store, &key, &ok, 0).await.unwrap();
        assert_eq!(store.push_subscriptions().unwrap(), [("b".to_string(), ok)]);
    }
}
