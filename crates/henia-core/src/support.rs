//! Messages to support, open to everyone, and the summary of past usage the user may send
//! once with their yes to usage data. Both go to Henia's server. A message to support
//! carries a proof of work against spam; the summary goes only after the server took a
//! batch from this install, since it knows installs from their batches.
//!
//! The summary is built only from what Henia keeps anyway to work: sessions, their
//! finished turns and the usage records. Nothing is recorded for it while usage data is
//! off; it counts what is already there, by local day, before the day of the yes.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use base64::Engine as _;
use chrono::{Duration as Days, Local, NaiveDate, TimeZone};
use henia_protocol::{
    EngineKind, SessionKind, SupportOutcome, SupportRequest, TelemetryBatch, TelemetryConsent,
    TelemetryPast, UsageRecord,
};
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::app::Shared;
use crate::now_ms;
use crate::telemetry::{self, Model, PAST};

const SUPPORT: &str = "/v1/support";
const CHALLENGE: &str = "/v1/support/challenge";
const SUMMARY: &str = "/v1/telemetry/summary";
/// Days of the summary, the last before the day of the yes.
pub const PAST_DAYS: i64 = 90;
pub const MAX_IMAGES: usize = 5;
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;

fn invalid(field: &str, error: &str) -> SupportOutcome {
    SupportOutcome::Invalid {
        field: field.into(),
        error: error.into(),
    }
}

/// The server's check of an address: a local part of 1 to 64 characters without spaces or
/// characters that could start a header, and a domain of at least two dot separated labels.
pub fn email_ok(email: &str) -> bool {
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    email.len() <= 254
        && (1..=64).contains(&local.chars().count())
        && !local
            .chars()
            .any(|c| c.is_whitespace() || r#"@?&%,;:<>()[]\"'"#.contains(c))
        && domain.split('.').count() >= 2
        && domain.split('.').all(label)
}

/// The type of an image by its first bytes: PNG, JPEG or WebP only.
fn image_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("image/jpeg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

/// A file name the multipart header can carry as it is.
fn file_name(name: &str, index: usize) -> String {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .take(100)
        .collect();
    if clean.is_empty() {
        format!("image-{}", index + 1)
    } else {
        clean
    }
}

type Image = (String, &'static str, Vec<u8>);

/// The request checked as the server checks it, with its images decoded.
fn check(request: &SupportRequest) -> Result<Vec<Image>, SupportOutcome> {
    let name = request.name.trim().chars().count();
    if name == 0 || name > 100 {
        return Err(invalid("name", "A name of 1 to 100 characters is needed."));
    }
    if !email_ok(request.email.trim()) {
        return Err(invalid("email", "A valid email address is needed."));
    }
    let message = request.message.trim().chars().count();
    if message == 0 || message > 10_000 {
        return Err(invalid(
            "message",
            "A message of 1 to 10000 characters is needed.",
        ));
    }
    if request.terms_version.is_empty() || request.privacy_version.is_empty() {
        return Err(invalid(
            "terms",
            "The Terms of Use and the Privacy Policy must be accepted.",
        ));
    }
    if request.images.len() > MAX_IMAGES {
        return Err(invalid("image", "At most 5 images."));
    }
    request
        .images
        .iter()
        .enumerate()
        .map(|(i, image)| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .map_err(|_| invalid("image", "An image could not be read."))?;
            if bytes.len() > MAX_IMAGE_BYTES {
                return Err(invalid("image", "An image is larger than 5 MB."));
            }
            let kind =
                image_type(&bytes).ok_or_else(|| invalid("image", "Only PNG, JPEG and WebP."))?;
            Ok((file_name(&image.name, i), kind, bytes))
        })
        .collect()
}

/// A multipart/form-data body: its boundary and bytes.
#[cfg(test)]
fn multipart(fields: &[(&str, &str)], images: &[Image]) -> (String, Vec<u8>) {
    multipart_with_diagnostics(fields, images, None)
}

fn multipart_with_diagnostics(
    fields: &[(&str, &str)],
    images: &[Image],
    diagnostics: Option<&[u8]>,
) -> (String, Vec<u8>) {
    let boundary = format!("henia-{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::new();
    for (name, value) in fields {
        body.extend(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                .as_bytes(),
        );
        body.extend(value.as_bytes());
        body.extend(b"\r\n");
    }
    for (file, kind, bytes) in images {
        body.extend(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"image\"; \
                 filename=\"{file}\"\r\nContent-Type: {kind}\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    if let Some(bytes) = diagnostics {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"diagnostics\"; filename=\"diagnostics.json\"\r\nContent-Type: application/json\r\n\r\n").as_bytes());
        body.extend(bytes);
        body.extend(b"\r\n");
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    (boundary, body)
}

/// A proof of work the server asks for before it takes a message: a nonce such that
/// sha256(challenge + ":" + nonce) starts with `bits` zero bits.
#[derive(serde::Deserialize)]
struct Challenge {
    challenge: String,
    bits: u32,
}

/// The most work the core does for one message; a server asking more is refused.
const MAX_BITS: u32 = 28;

fn leading_zero_bits(digest: &[u8]) -> u32 {
    let mut bits = 0;
    for byte in digest {
        if *byte == 0 {
            bits += 8;
        } else {
            return bits + byte.leading_zeros();
        }
    }
    bits
}

/// The first nonce that does the work.
pub fn solve(challenge: &str, bits: u32) -> u64 {
    use sha2::{Digest, Sha256};
    (0u64..)
        .find(|nonce| {
            leading_zero_bits(&Sha256::digest(format!("{challenge}:{nonce}").as_bytes())) >= bits
        })
        .unwrap_or_default()
}

/// A fresh challenge from the server, solved off the async threads.
async fn work(shared: &Shared) -> Result<(String, u64), SupportOutcome> {
    let telemetry = &shared.telemetry;
    let response = telemetry
        .client
        .get(telemetry.url(CHALLENGE))
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| {
            telemetry.fall_back();
            SupportOutcome::Unreachable
        })?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(outcome_of(status, None));
    }
    let challenge: Challenge = response
        .json()
        .await
        .map_err(|_| SupportOutcome::Failed { status })?;
    if challenge.bits > MAX_BITS {
        return Err(SupportOutcome::Failed { status });
    }
    let text = challenge.challenge.clone();
    let nonce = tokio::task::spawn_blocking(move || solve(&text, challenge.bits))
        .await
        .map_err(|_| SupportOutcome::Failed { status })?;
    Ok((challenge.challenge, nonce))
}

/// Sends a message to support, open to everyone whatever they chose about usage data:
/// checked here first, then the proof of work, then the message. A challenge the server
/// no longer takes is fetched again once.
pub(crate) async fn send(shared: &Shared, request: SupportRequest) -> SupportOutcome {
    let images = match check(&request) {
        Ok(images) => images,
        Err(outcome) => return outcome,
    };
    let diagnostics = match request.diagnostics_id.as_deref() {
        Some(id) => match crate::lock(&shared.support_diagnostics).bytes(id, now_ms()) {
            Some(bytes) => Some(bytes),
            None => {
                return invalid(
                    "diagnostics",
                    "The diagnostic preview expired. Prepare it again before sending.",
                )
            }
        },
        None => None,
    };
    let telemetry = &shared.telemetry;
    // Only while usage data is on: the id ties the message to its batches.
    let install_id = telemetry.current_id().unwrap_or_default();
    let app = telemetry.app();
    let version = app["version"].as_str().unwrap_or_default().to_string();
    let os = app["os"].as_str().unwrap_or_default().to_string();
    let mut outcome = SupportOutcome::Unreachable;
    for _ in 0..2 {
        let (challenge, nonce) = match work(shared).await {
            Ok(done) => done,
            Err(outcome) => return outcome,
        };
        let nonce = nonce.to_string();
        let mut fields = vec![
            ("name", request.name.trim()),
            ("email", request.email.trim()),
            ("message", request.message.as_str()),
            ("app_version", version.as_str()),
            ("os", os.as_str()),
            ("terms_version", request.terms_version.as_str()),
            ("privacy_version", request.privacy_version.as_str()),
            ("challenge", challenge.as_str()),
            ("nonce", nonce.as_str()),
        ];
        if !install_id.is_empty() {
            fields.insert(0, ("install_id", install_id.as_str()));
        }
        let (boundary, body) =
            multipart_with_diagnostics(&fields, &images, diagnostics.as_deref().map(Vec::as_slice));
        let sent = telemetry
            .client
            .post(telemetry.url(SUPPORT))
            .header(
                "content-type",
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
            .timeout(Duration::from_secs(120))
            .send()
            .await;
        let Ok(response) = sent else {
            telemetry.fall_back();
            return SupportOutcome::Unreachable;
        };
        let status = response.status().as_u16();
        let answer: Value = response.json().await.unwrap_or(Value::Null);
        outcome = outcome_of(status, Some(&answer));
        let stale = status == 409
            || matches!(&outcome, SupportOutcome::Invalid { field, .. } if field == "challenge");
        if !stale {
            break;
        }
    }
    if matches!(outcome, SupportOutcome::Sent { .. }) {
        if let Some(id) = &request.diagnostics_id {
            crate::lock(&shared.support_diagnostics).remove(id);
        }
    }
    outcome
}

fn outcome_of(status: u16, answer: Option<&Value>) -> SupportOutcome {
    let text = |key: &str| {
        answer
            .and_then(|a| a[key].as_str())
            .unwrap_or_default()
            .to_string()
    };
    match status {
        200..=299 => SupportOutcome::Sent { id: text("id") },
        400 => SupportOutcome::Invalid {
            field: text("field"),
            error: text("error"),
        },
        413 => SupportOutcome::TooLarge,
        429 => SupportOutcome::TooMany,
        status => SupportOutcome::Failed { status },
    }
}

/// The value as the wire names it.
fn wire(value: impl Serialize) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "other".into())
}

fn day_of(ms: u64) -> Option<NaiveDate> {
    Local
        .timestamp_millis_opt(ms as i64)
        .single()
        .map(|t| t.date_naive())
}

fn start_of(day: NaiveDate) -> u64 {
    day.and_hms_opt(0, 0, 0)
        .and_then(|t| Local.from_local_datetime(&t).earliest())
        .map_or(0, |t| t.timestamp_millis().max(0) as u64)
}

/// The day of `ms` in the summary, when it falls within `range`.
fn slot(
    days: &mut BTreeMap<NaiveDate, Day>,
    range: std::ops::Range<u64>,
    ms: u64,
) -> Option<&mut Day> {
    let day = day_of(ms).filter(|_| range.contains(&ms))?;
    Some(days.entry(day).or_default())
}

#[derive(Default)]
struct Day {
    sessions: u64,
    turns: u64,
    engines: BTreeMap<String, u64>,
    models: BTreeMap<String, u64>,
}

/// The summary body as it goes out: the days before the day of the yes (today while
/// there is none), with only what has a count.
pub(crate) fn past_body(shared: &Shared) -> String {
    let store = &shared.store;
    let status = shared.telemetry.status(store);
    let yes = status
        .decided_at
        .filter(|_| status.consent == TelemetryConsent::On)
        .unwrap_or_else(now_ms);
    let last = day_of(yes).unwrap_or_else(|| Local::now().date_naive());
    let first = last - Days::days(PAST_DAYS);
    let (from, to) = (start_of(first), start_of(last));
    let mut days: BTreeMap<NaiveDate, Day> = BTreeMap::new();
    let sessions = store.load_sessions().unwrap_or_default();
    for info in &sessions {
        if info.kind != SessionKind::Main {
            continue;
        }
        if let Some(day) = slot(&mut days, from..to, info.created_at) {
            day.sessions += 1;
        }
    }
    // Engine and model of a turn, as the server counts them: from the last request of its
    // session before the turn ended, else the engine of the session.
    let mut requests: HashMap<String, Vec<UsageRecord>> = HashMap::new();
    for record in store.usage().unwrap_or_default() {
        if record.purpose.is_none() {
            requests
                .entry(record.session_id.clone())
                .or_default()
                .push(record);
        }
    }
    for (session_id, ts) in store.turns(from, to).unwrap_or_default() {
        let Some(day) = slot(&mut days, from..to, ts) else {
            continue;
        };
        day.turns += 1;
        let last = requests
            .get(&session_id)
            .and_then(|list| list.iter().rev().find(|r| r.at <= ts));
        let engine = match last {
            Some(r) if r.engine.starts_with("agent:") => Some(telemetry::Engine::Acp),
            Some(_) => Some(telemetry::Engine::Native),
            None => sessions
                .iter()
                .find(|s| s.id == session_id)
                .map(|s| match s.engine.kind {
                    EngineKind::Agent => telemetry::Engine::Acp,
                    _ => telemetry::Engine::Native,
                }),
        };
        if let Some(engine) = engine {
            *day.engines.entry(wire(engine)).or_default() += 1;
        }
        let Some(record) = last else {
            continue;
        };
        let model = match (record.engine.strip_prefix("provider:"), &record.model) {
            (Some(provider_id), Some(model)) => Model::of(
                shared.telemetry_provider(Some(provider_id)),
                model,
                shared.stored_model_info(provider_id, model).is_some(),
            ),
            _ => Model::custom(),
        };
        *day.models.entry(wire(model)).or_default() += 1;
    }
    let days: Vec<Value> = days
        .into_iter()
        .map(|(date, d)| {
            let mut day = Map::new();
            day.insert("date".into(), json!(date.format("%Y-%m-%d").to_string()));
            if d.sessions > 0 {
                day.insert("sessions".into(), json!(d.sessions));
            }
            if d.turns > 0 {
                day.insert("turns".into(), json!(d.turns));
            }
            if !d.engines.is_empty() {
                day.insert("engines".into(), json!(d.engines));
            }
            if !d.models.is_empty() {
                day.insert("models".into(), json!(d.models));
            }
            Value::Object(day)
        })
        .collect();
    json!({ "install_id": status.install_id, "days": days }).to_string()
}

/// Sends the summary once, when it is wanted and the server took a batch from this install.
pub(crate) async fn send_past(shared: &Shared) {
    let telemetry = &shared.telemetry;
    let _sending = telemetry.sending.lock().await;
    if telemetry::past(&shared.store) != TelemetryPast::Wanted || !telemetry.known() {
        return;
    }
    let Some(install_id) = telemetry.current_id() else {
        return;
    };
    let body = past_body(shared);
    let url = telemetry.url(SUMMARY);
    let sent = telemetry
        .client
        .post(&url)
        .header("content-type", "application/json")
        .body(body.clone())
        .timeout(Duration::from_secs(20))
        .send()
        .await;
    let status = sent.ok().map(|r| r.status().as_u16());
    telemetry.log(
        &install_id,
        TelemetryBatch {
            at: now_ms(),
            url,
            body,
            status,
        },
    );
    // Taken, taken before, or refused for good. An unknown install or a busy server: later.
    let done = status.is_some_and(|s| (200..300).contains(&s) || s == 409 || s == 400);
    if done && telemetry.is_on() && telemetry.current_id() == Some(install_id) {
        let _ = shared.store.set_setting(PAST, Some("sent"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn support_requests_are_checked_as_the_server_checks_them() {
        let png = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nrest");
        let request = |name: &str, email: &str, images: Vec<&str>| SupportRequest {
            diagnostics_id: None,
            name: name.into(),
            email: email.into(),
            message: "It stopped.".into(),
            terms_version: "2026-11-14".into(),
            privacy_version: "2026-11-14".into(),
            images: images
                .into_iter()
                .map(|data| henia_protocol::SupportImage {
                    name: "shot.png".into(),
                    data: data.into(),
                })
                .collect(),
        };
        let field = |r: SupportRequest| match check(&r) {
            Err(SupportOutcome::Invalid { field, .. }) => field,
            _ => "ok".into(),
        };
        assert_eq!(field(request("Ann", "ann@example.test", vec![&png])), "ok");
        assert_eq!(field(request(" ", "ann@example.test", vec![])), "name");
        assert_eq!(field(request("Ann", "ann@example", vec![])), "email");
        assert_eq!(field(request("Ann", "a b@example.test", vec![])), "email");
        assert_eq!(field(request("Ann", "a&b@example.test", vec![])), "email");
        assert_eq!(field(request("Ann", "ann@exa_mple.test", vec![])), "email");
        assert_eq!(
            field(request("Ann", "a.b+c@mail.example.test", vec![])),
            "ok"
        );
        let gif = base64::engine::general_purpose::STANDARD.encode(b"GIF89a....");
        assert_eq!(
            field(request("Ann", "ann@example.test", vec![&gif])),
            "image"
        );
        assert_eq!(
            field(request("Ann", "ann@example.test", vec![&png; 6])),
            "image"
        );
    }

    #[test]
    fn the_work_finds_a_nonce_with_the_asked_zero_bits() {
        use sha2::{Digest, Sha256};
        assert_eq!(leading_zero_bits(&[0, 0, 0b0001_0000]), 19);
        assert_eq!(leading_zero_bits(&[0xff]), 0);
        let nonce = solve("abc", 12);
        let digest = Sha256::digest(format!("abc:{nonce}").as_bytes());
        assert!(leading_zero_bits(&digest) >= 12);
        // The first such nonce: none before it does the work.
        assert!((0..nonce)
            .all(|n| { leading_zero_bits(&Sha256::digest(format!("abc:{n}").as_bytes())) < 12 }));
    }

    #[test]
    fn a_multipart_body_carries_every_field_and_image() {
        let (boundary, body) = multipart(
            &[("name", "Ann")],
            &[("a.png".into(), "image/png", b"PNGDATA".to_vec())],
        );
        let text = String::from_utf8_lossy(&body);
        assert!(text.contains("name=\"name\"\r\n\r\nAnn\r\n"));
        assert!(text.contains("name=\"image\"; filename=\"a.png\"\r\nContent-Type: image/png"));
        assert!(text.ends_with(&format!("--{boundary}--\r\n")));
    }
}
