//! MQTT: one link to a broker per session, the messages it received kept in a ring with
//! the topics seen, publishing, and the numbers in payloads for a chart.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use henia_protocol::{MqttLink, MqttMessage};
use rumqttc::{AsyncClient, Event as MqttEvent, MqttOptions, Packet, QoS};

use crate::{hardware, lock, now_ms};

const RING: usize = 2_000;
/// Longer payloads are cut for the feed and the model.
const MAX_PAYLOAD: usize = 4_000;

pub struct Link {
    pub broker: String,
    pub session_id: String,
    client: AsyncClient,
    state: Mutex<State>,
    task: tokio::task::JoinHandle<()>,
    /// Sends what came to the clients' live chart, a batch about every 100 ms.
    flusher: Mutex<Option<tokio::task::JoinHandle<()>>>,
}

#[derive(Default)]
struct State {
    messages: VecDeque<MqttMessage>,
    dropped: u64,
    topics: BTreeSet<String>,
    subscriptions: Vec<String>,
    /// Why the link stopped working, when it did.
    error: Option<String>,
    /// How far the agent has read.
    read: u64,
    /// Received and not shown live yet.
    fresh: Vec<MqttMessage>,
}

impl Link {
    pub fn total(&self) -> u64 {
        let state = lock(&self.state);
        state.dropped + state.messages.len() as u64
    }

    pub fn since(&self, offset: u64) -> Vec<MqttMessage> {
        let state = lock(&self.state);
        let skip = offset.saturating_sub(state.dropped) as usize;
        state.messages.iter().skip(skip).cloned().collect()
    }

    /// The messages the agent has not read yet, received or sent.
    pub fn unread(&self) -> Vec<MqttMessage> {
        let mut state = lock(&self.state);
        let skip = state.read.saturating_sub(state.dropped) as usize;
        let out: Vec<MqttMessage> = state.messages.iter().skip(skip).cloned().collect();
        state.read = state.dropped + state.messages.len() as u64;
        out
    }

    pub fn topics(&self) -> Vec<String> {
        lock(&self.state).topics.iter().cloned().collect()
    }

    pub fn error(&self) -> Option<String> {
        lock(&self.state).error.clone()
    }

    fn push(&self, message: MqttMessage) {
        let mut state = lock(&self.state);
        if !message.sent {
            state.topics.insert(message.topic.clone());
            if state.fresh.len() < 500 {
                state.fresh.push(message.clone());
            }
        }
        if state.messages.len() >= RING {
            state.messages.pop_front();
            state.dropped += 1;
        }
        state.messages.push_back(message);
    }

    pub async fn subscribe(&self, filters: &[String]) -> Result<(), String> {
        for filter in filters {
            valid_filter(filter)?;
            self.client
                .subscribe(filter.as_str(), QoS::AtMostOnce)
                .await
                .map_err(|e| format!("Cannot subscribe to {filter}: {e}"))?;
            let mut state = lock(&self.state);
            if !state.subscriptions.contains(filter) {
                state.subscriptions.push(filter.clone());
            }
        }
        hardware::changed();
        Ok(())
    }

    pub async fn publish(
        &self,
        topic: &str,
        payload: &str,
        retain: bool,
    ) -> Result<MqttMessage, String> {
        if topic.is_empty() || topic.contains(['+', '#']) {
            return Err("Publish to one topic, without + or #.".into());
        }
        self.client
            .publish(topic, QoS::AtLeastOnce, retain, payload.as_bytes().to_vec())
            .await
            .map_err(|e| format!("Cannot publish to {topic}: {e}"))?;
        let message = MqttMessage {
            at: now_ms(),
            topic: topic.to_string(),
            payload: payload.to_string(),
            retained: retain,
            sent: true,
            values: Vec::new(),
        };
        self.push(message.clone());
        Ok(message)
    }

    fn info(&self) -> MqttLink {
        MqttLink {
            broker: self.broker.clone(),
            session_id: self.session_id.clone(),
            topics: lock(&self.state).subscriptions.clone(),
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
        if let Some(flusher) = lock(&self.flusher).take() {
            flusher.abort();
        }
    }
}

fn links_map() -> &'static Mutex<HashMap<String, Arc<Link>>> {
    static LINKS: OnceLock<Mutex<HashMap<String, Arc<Link>>>> = OnceLock::new();
    LINKS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn links() -> Vec<MqttLink> {
    let mut out: Vec<MqttLink> = lock(links_map()).values().map(|l| l.info()).collect();
    out.sort_by(|a, b| a.session_id.cmp(&b.session_id));
    out
}

pub fn get(session_id: &str) -> Option<Arc<Link>> {
    lock(links_map()).get(session_id).cloned()
}

/// `mqtt://host:port`, `host:port` or `host` (port 1883).
pub fn parse_broker(broker: &str) -> Result<(String, u16), String> {
    let rest = broker
        .trim()
        .trim_start_matches("mqtt://")
        .trim_start_matches("tcp://")
        .trim_end_matches('/');
    if rest.is_empty() {
        return Err("Give the broker, for example localhost:1883 or 192.168.1.10.".into());
    }
    if broker.contains("://") && !broker.starts_with("mqtt://") && !broker.starts_with("tcp://") {
        return Err("Only plain MQTT over TCP (mqtt://) is supported.".into());
    }
    if let Some(host) = rest.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
        return Ok((host.to_string(), 1883));
    }
    match rest.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.starts_with('[') => Ok((
            host.trim_start_matches('[')
                .trim_end_matches(']')
                .to_string(),
            port.parse()
                .map_err(|_| format!("`{port}` is not a port."))?,
        )),
        _ => Ok((rest.to_string(), 1883)),
    }
}

/// The broker as an address the web checks understand: an IPv6 host in brackets.
pub fn broker_url(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("http://[{host}]:{port}")
    } else {
        format!("http://{host}:{port}")
    }
}

/// `+` matches one level, `#` the rest (only at the end).
pub fn valid_filter(filter: &str) -> Result<(), String> {
    let levels: Vec<&str> = filter.split('/').collect();
    let ok = !filter.is_empty()
        && levels.iter().enumerate().all(|(i, level)| {
            (*level == "#" && i == levels.len() - 1) || *level == "+" || !level.contains(['+', '#'])
        });
    if ok {
        Ok(())
    } else {
        Err(format!("`{filter}` is not a topic filter."))
    }
}

pub fn matches(filter: &str, topic: &str) -> bool {
    let mut topic_levels = topic.split('/');
    for level in filter.split('/') {
        match level {
            "#" => return true,
            "+" => {
                if topic_levels.next().is_none() {
                    return false;
                }
            }
            exact => {
                if topic_levels.next() != Some(exact) {
                    return false;
                }
            }
        }
    }
    topic_levels.next().is_none()
}

/// Connects the session's link to a broker (replacing one it had) and waits for the
/// broker to accept.
pub async fn connect(
    session_id: &str,
    broker: &str,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Arc<Link>, String> {
    let (host, port) = parse_broker(broker)?;
    let id = format!("henia-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
    let mut options = MqttOptions::new(id, host.clone(), port);
    options.set_keep_alive(Duration::from_secs(15));
    options.set_max_packet_size(256 * 1024, 256 * 1024);
    if let Some(user) = username.filter(|u| !u.is_empty()) {
        options.set_credentials(user, password.unwrap_or_default());
    }
    let (client, mut events) = AsyncClient::new(options, 64);
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
    let shared: Arc<Mutex<Option<Arc<Link>>>> = Arc::new(Mutex::new(None));
    let slot = shared.clone();
    let shown = format!("{}:{port}", host_display(&host));
    let task = tokio::spawn(async move {
        let mut ready = Some(ready_tx);
        let mut failures = 0u32;
        loop {
            match events.poll().await {
                Ok(MqttEvent::Incoming(Packet::ConnAck(ack))) => {
                    failures = 0;
                    if let Some(tx) = ready.take() {
                        let _ = tx.send(if ack.code == rumqttc::ConnectReturnCode::Success {
                            Ok(())
                        } else {
                            Err(format!(
                                "The broker refused the connection ({:?}).",
                                ack.code
                            ))
                        });
                    }
                }
                Ok(MqttEvent::Incoming(Packet::Publish(publish))) => {
                    let link = lock(&slot).clone();
                    if let Some(link) = link {
                        let mut payload = String::from_utf8_lossy(&publish.payload).into_owned();
                        let values = crate::plot::payload(&publish.topic, &payload);
                        if payload.len() > MAX_PAYLOAD {
                            let mut end = MAX_PAYLOAD;
                            while !payload.is_char_boundary(end) {
                                end -= 1;
                            }
                            payload.truncate(end);
                            payload.push_str(" [cut]");
                        }
                        link.push(MqttMessage {
                            at: now_ms(),
                            topic: publish.topic.clone(),
                            payload,
                            retained: publish.retain,
                            sent: false,
                            values,
                        });
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    let text = error.to_string();
                    if let Some(tx) = ready.take() {
                        let _ = tx.send(Err(format!("Cannot reach the broker at {shown}: {text}")));
                        return;
                    }
                    if let Some(link) = lock(&slot).clone() {
                        lock(&link.state).error = Some(text);
                    }
                    failures += 1;
                    // rumqttc reconnects on the next poll; slow down while the broker is away.
                    tokio::time::sleep(Duration::from_millis((500 * failures as u64).min(5_000)))
                        .await;
                }
            }
        }
    });
    let ready = tokio::time::timeout(Duration::from_secs(8), ready_rx).await;
    let outcome = match ready {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("The MQTT link stopped while connecting.".into()),
        Err(_) => Err(format!(
            "The broker at {broker} did not answer in 8 seconds. Is it running, and is the port right (1883 by default)?"
        )),
    };
    if let Err(error) = outcome {
        task.abort();
        return Err(error);
    }
    let link = Arc::new(Link {
        broker: format!("{}:{port}", host_display(&host)),
        session_id: session_id.to_string(),
        client,
        state: Mutex::new(State::default()),
        task,
        flusher: Mutex::new(None),
    });
    let weak = Arc::downgrade(&link);
    let flusher = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(100));
        loop {
            tick.tick().await;
            let Some(link) = weak.upgrade() else { return };
            let fresh = std::mem::take(&mut lock(&link.state).fresh);
            if !fresh.is_empty() {
                hardware::emit(henia_protocol::Event::MqttData {
                    broker: link.broker.clone(),
                    session_id: link.session_id.clone(),
                    messages: fresh,
                });
            }
        }
    });
    *lock(&link.flusher) = Some(flusher);
    *lock(&shared) = Some(link.clone());
    // The link it replaces stops.
    close(session_id);
    lock(links_map()).insert(session_id.to_string(), link.clone());
    hardware::changed();
    Ok(link)
}

fn host_display(host: &str) -> String {
    if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

pub fn close(session_id: &str) -> bool {
    let link = lock(links_map()).remove(session_id);
    if let Some(link) = &link {
        link.task.abort();
        if let Some(flusher) = lock(&link.flusher).take() {
            flusher.abort();
        }
        hardware::changed();
    }
    link.is_some()
}

pub fn release(sessions: &HashSet<String>) {
    let ids: Vec<String> = lock(links_map())
        .keys()
        .filter(|id| sessions.contains(*id))
        .cloned()
        .collect();
    for id in ids {
        close(&id);
    }
}

pub fn close_all() {
    let ids: Vec<String> = lock(links_map()).keys().cloned().collect();
    for id in ids {
        close(&id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brokers_and_filters() {
        assert_eq!(
            parse_broker("localhost").unwrap(),
            ("localhost".into(), 1883)
        );
        assert_eq!(
            parse_broker("mqtt://192.168.1.5:1884/").unwrap(),
            ("192.168.1.5".into(), 1884)
        );
        assert_eq!(parse_broker("[::1]:1883").unwrap(), ("::1".into(), 1883));
        assert_eq!(parse_broker("[::1]").unwrap(), ("::1".into(), 1883));
        assert_eq!(broker_url("::1", 1883), "http://[::1]:1883");
        assert!(parse_broker("mqtts://x").is_err());
        assert!(parse_broker("host:abc").is_err());
        assert!(matches("home/+/temp", "home/kitchen/temp"));
        assert!(!matches("home/+/temp", "home/kitchen/hum"));
        assert!(matches("home/#", "home/kitchen/temp"));
        assert!(matches("#", "a/b"));
        assert!(!matches("a/b", "a/b/c"));
        assert!(valid_filter("a/+/#").is_ok());
        assert!(valid_filter("a/#/b").is_err());
        assert!(valid_filter("a+/b").is_err());
    }
}
