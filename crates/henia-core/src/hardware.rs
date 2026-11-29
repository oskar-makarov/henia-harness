//! What the hardware tools share: the events to the clients, the status of open ports,
//! simulators and MQTT links, what the user allowed for the rest of a session, and
//! stopping everything at once or what a session left.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use henia_protocol::{Event, HardwareStatus, SimulatorRun};
use tokio::sync::broadcast;

use crate::lock;

type Weak = broadcast::WeakSender<(String, Event)>;

/// The event channels of the cores in this process: one in the app, several in tests.
fn events() -> &'static Mutex<Vec<Weak>> {
    static EVENTS: OnceLock<Mutex<Vec<Weak>>> = OnceLock::new();
    EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Where hardware events go: the core's event channel, added when it starts.
pub(crate) fn set_events(sender: broadcast::Sender<(String, Event)>) {
    lock(events()).push(sender.downgrade());
}

/// Sends an event to the clients of every core still running.
pub(crate) fn emit(event: Event) {
    let mut channels = lock(events());
    channels.retain(|weak| match weak.upgrade() {
        Some(sender) => {
            let _ = sender.send((String::new(), event.clone()));
            true
        }
        None => false,
    });
}

fn simulators() -> &'static Mutex<Vec<SimulatorRun>> {
    static RUNS: OnceLock<Mutex<Vec<SimulatorRun>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(Vec::new()))
}

/// A simulator started: it shows until it exits or is stopped.
pub(crate) fn add_simulator(run: SimulatorRun) {
    lock(simulators()).push(run);
    changed();
}

pub(crate) fn remove_simulator(process_id: u32) {
    let mut runs = lock(simulators());
    let before = runs.len();
    runs.retain(|r| r.process_id != process_id);
    let gone = runs.len() != before;
    drop(runs);
    if gone {
        changed();
    }
}

pub fn status() -> HardwareStatus {
    // Simulators that exited on their own drop out.
    lock(simulators())
        .retain(|r| crate::wait::job(r.process_id).is_none_or(|job| job.exited().is_none()));
    HardwareStatus {
        ports: crate::serial::open_ports(),
        simulators: lock(simulators()).clone(),
        mqtt: crate::mqtt::links(),
    }
}

/// Tells the clients what is open and running now.
pub(crate) fn changed() {
    emit(Event::HardwareUpdated { hardware: status() });
}

fn allowed() -> &'static Mutex<HashSet<(String, String)>> {
    static ALLOWED: OnceLock<Mutex<HashSet<(String, String)>>> = OnceLock::new();
    ALLOWED.get_or_init(|| Mutex::new(HashSet::new()))
}

/// The user allowed `key` (writing to a port, flashing a board, the camera...) for the
/// rest of the session.
pub(crate) fn is_allowed(session_id: &str, key: &str) -> bool {
    lock(allowed()).contains(&(session_id.to_string(), key.to_string()))
}

pub(crate) fn allow(session_id: &str, key: &str) {
    lock(allowed()).insert((session_id.to_string(), key.to_string()));
}

/// Everything these sessions left: their ports, simulators, MQTT links and what the
/// user allowed them. Called when a session stops for good (deleted, archived) and when
/// the core shuts down.
pub(crate) fn release(sessions: &HashSet<String>) {
    crate::serial::release(sessions);
    crate::mqtt::release(sessions);
    let pids: Vec<u32> = lock(simulators())
        .iter()
        .filter(|r| sessions.contains(&r.session_id))
        .map(|r| r.process_id)
        .collect();
    for pid in pids {
        let _ = crate::process::stop(pid);
        remove_simulator(pid);
    }
    lock(allowed()).retain(|(session, _)| !sessions.contains(session));
}

/// "Stop all": closes every serial port (so nothing more is written), stops every
/// simulator and MQTT link. What the user allowed is forgotten too: the next write asks.
pub(crate) fn stop_all() {
    crate::serial::close_all();
    crate::mqtt::close_all();
    let pids: Vec<u32> = lock(simulators()).iter().map(|r| r.process_id).collect();
    for pid in pids {
        let _ = crate::process::stop(pid);
    }
    lock(simulators()).clear();
    lock(allowed()).clear();
    changed();
}
