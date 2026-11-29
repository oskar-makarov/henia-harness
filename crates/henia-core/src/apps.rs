//! Local apps: a dev server the agent starts in a command or a terminal.
//!
//! While such a program runs, its process tree is checked every couple of seconds for a
//! TCP port it listens on at this computer. The URL it prints (`Local: http://localhost:5173/`)
//! gives the scheme and the path, but only for a port the tree really listens on: a URL in
//! test output or in a `curl` line makes no card. A port with no printed URL is announced
//! only when it answers HTTP. Each URL is announced once, and as stopped when the program
//! ends or the server moves to another port.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use henia_protocol::{Event, TimedEvent};
use regex::Regex;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::lock;

type Emit = Arc<dyn Fn(Event) + Send + Sync>;

const TICK: Duration = Duration::from_millis(1500);
/// Printed URLs kept per program, the latest last.
const MAX_HINTS: usize = 8;
/// An unfinished line longer than this is not a URL line.
const MAX_LINE: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Hint {
    url: String,
    port: u16,
}

#[derive(Default)]
struct State {
    line: String,
    hints: Vec<Hint>,
    announced: Option<Hint>,
    /// A port was seen with no printed URL: it gets one more tick for the URL.
    waited: bool,
    /// Ports that did not answer HTTP.
    not_http: HashSet<u16>,
    ended: bool,
}

/// One program the agent started, watched for the app it serves.
pub(crate) struct Watch {
    root: u32,
    emit: Emit,
    state: Mutex<State>,
}

#[derive(Default)]
struct Watches {
    list: Vec<Arc<Watch>>,
    polling: bool,
    /// The runtime the poller runs on. A poller dies with its runtime, so a `watch` from
    /// another runtime starts its own instead of trusting one that is gone.
    runtime: Option<tokio::runtime::Id>,
}

fn watches() -> &'static Mutex<Watches> {
    static WATCHES: OnceLock<Mutex<Watches>> = OnceLock::new();
    WATCHES.get_or_init(Default::default)
}

/// Announced apps whose program still runs: (pid, url).
fn live() -> &'static Mutex<HashSet<(u32, String)>> {
    static LIVE: OnceLock<Mutex<HashSet<(u32, String)>>> = OnceLock::new();
    LIVE.get_or_init(Default::default)
}

/// The address of an app that runs now, for `app_open` with no address.
pub(crate) fn running_url() -> Option<String> {
    lock(live()).iter().map(|(_, url)| url.clone()).max()
}

/// Starts watching a program the agent started. Call `end` when it ends.
pub(crate) fn watch(pid: Option<u32>, emit: Emit) -> Option<Arc<Watch>> {
    let watch = Arc::new(Watch {
        root: pid?,
        emit,
        state: Mutex::default(),
    });
    let mut watches = lock(watches());
    watches.list.push(watch.clone());
    let runtime = tokio::runtime::Handle::current().id();
    if !watches.polling || watches.runtime != Some(runtime) {
        watches.polling = true;
        watches.runtime = Some(runtime);
        tokio::spawn(poll(runtime));
    }
    Some(watch)
}

/// Replayed history: an app whose program is gone is shown as stopped. After a restart of
/// Henia none of them runs: its children ended with it.
pub(crate) fn settle(history: &mut [TimedEvent]) {
    let live = lock(live());
    for timed in history {
        if let Event::LocalApp { pid, url, running } = &mut timed.event {
            if *running && !live.contains(&(*pid, url.clone())) {
                *running = false;
            }
        }
    }
}

impl Watch {
    /// Output of the program, for the URLs it prints.
    pub(crate) fn output(&self, chunk: &str) {
        let mut state = lock(&self.state);
        if state.ended {
            return;
        }
        state.line.push_str(chunk);
        while let Some(end) = state.line.find('\n') {
            let line: String = state.line.drain(..=end).collect();
            for hint in hints(&line) {
                state.hints.retain(|h| *h != hint);
                state.hints.push(hint);
            }
            let extra = state.hints.len().saturating_sub(MAX_HINTS);
            state.hints.drain(..extra);
        }
        if state.line.len() > MAX_LINE {
            state.line.clear();
        }
    }

    /// The program ended: its app, if it had one, is stopped.
    pub(crate) fn end(self: &Arc<Self>) {
        lock(watches()).list.retain(|w| !Arc::ptr_eq(w, self));
        let mut state = lock(&self.state);
        state.ended = true;
        if let Some(old) = state.announced.take() {
            self.stopped(old);
        }
    }

    fn stopped(&self, old: Hint) {
        lock(live()).remove(&(self.root, old.url.clone()));
        (self.emit)(Event::LocalApp {
            pid: self.root,
            url: old.url,
            running: false,
        });
    }

    /// Announces the app at `hint`, unless it already is. Events go out under the lock,
    /// so a stop never overtakes its start.
    fn announce(&self, hint: Hint) {
        let mut state = lock(&self.state);
        if state.ended || state.announced.as_ref() == Some(&hint) {
            return;
        }
        if let Some(old) = state.announced.take() {
            self.stopped(old);
        }
        lock(live()).insert((self.root, hint.url.clone()));
        (self.emit)(Event::LocalApp {
            pid: self.root,
            url: hint.url.clone(),
            running: true,
        });
        state.announced = Some(hint);
    }

    /// One look at the ports the program's tree listens on.
    async fn tick(&self, ports: Option<&BTreeSet<u16>>) {
        let Some(ports) = ports.filter(|p| !p.is_empty()) else {
            lock(&self.state).waited = false;
            return;
        };
        let candidates: Vec<u16> = {
            let mut state = lock(&self.state);
            let hinted = state
                .hints
                .iter()
                .rev()
                .find(|h| ports.contains(&h.port))
                .cloned();
            if let Some(hint) = hinted {
                drop(state);
                self.announce(hint);
                return;
            }
            // Still serving where it was announced.
            if state
                .announced
                .as_ref()
                .is_some_and(|a| ports.contains(&a.port))
            {
                return;
            }
            if !state.waited {
                state.waited = true;
                return;
            }
            ports
                .iter()
                .filter(|p| !state.not_http.contains(p))
                .copied()
                .collect()
        };
        for port in candidates {
            if answers_http(port).await {
                self.announce(Hint {
                    url: format!("http://localhost:{port}/"),
                    port,
                });
                return;
            }
            lock(&self.state).not_http.insert(port);
        }
    }
}

/// Checks the watched programs until none is left.
async fn poll(runtime: tokio::runtime::Id) {
    /// A poller cancelled with its runtime lets the next `watch` start a new one. One that
    /// another runtime has replaced leaves the flag to its successor.
    struct Stopped(tokio::runtime::Id);
    impl Drop for Stopped {
        fn drop(&mut self) {
            let mut watches = lock(watches());
            if watches.runtime == Some(self.0) {
                watches.polling = false;
            }
        }
    }
    let stopped = Stopped(runtime);
    loop {
        tokio::time::sleep(TICK).await;
        let list = {
            let mut watches = lock(watches());
            if watches.list.is_empty() {
                if watches.runtime == Some(runtime) {
                    watches.polling = false;
                }
                // Reset here, under the lock: a poller started after this one stays counted.
                std::mem::forget(stopped);
                return;
            }
            watches.list.clone()
        };
        let roots: Vec<u32> = list.iter().map(|w| w.root).collect();
        let Ok(ports) = tokio::task::spawn_blocking(move || ports_of(&roots)).await else {
            continue;
        };
        for watch in list {
            watch.tick(ports.get(&watch.root)).await;
        }
    }
}

/// The TCP ports on this computer that each root's tree listens on.
fn ports_of(roots: &[u32]) -> HashMap<u32, BTreeSet<u16>> {
    let trees = crate::process::trees(roots);
    if trees.is_empty() {
        return HashMap::new();
    }
    let Ok(sockets) = listeners::get_all() else {
        return HashMap::new();
    };
    let mut by_pid: HashMap<u32, BTreeSet<u16>> = HashMap::new();
    for socket in sockets {
        let ip = socket.socket.ip();
        // Some Windows setups report a listening socket with no state at all (0), which
        // comes out as `Unknown`. A connected socket always has its state.
        let listening = matches!(
            socket.state,
            listeners::SocketState::Listen | listeners::SocketState::Unknown
        );
        if socket.protocol == listeners::Protocol::TCP
            && listening
            && (ip.is_loopback() || ip.is_unspecified())
        {
            by_pid
                .entry(socket.process.pid)
                .or_default()
                .insert(socket.socket.port());
        }
    }
    trees
        .into_iter()
        .map(|(root, pids)| {
            let ports = pids
                .iter()
                .filter_map(|pid| by_pid.get(pid))
                .flatten()
                .copied()
                .collect();
            (root, ports)
        })
        .collect()
}

/// Does the port answer an HTTP request within a second?
async fn answers_http(port: u16) -> bool {
    let probe = async {
        let mut stream = tokio::net::TcpStream::connect(("localhost", port))
            .await
            .ok()?;
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")
            .await
            .ok()?;
        let mut head = [0u8; 5];
        stream.read_exact(&mut head).await.ok()?;
        Some(&head == b"HTTP/")
    };
    matches!(
        tokio::time::timeout(Duration::from_secs(1), probe).await,
        Ok(Some(true))
    )
}

/// The local URLs in one line of output. Colors are taken out first: Vite prints the port
/// in bold, inside the URL. An address for all interfaces is opened as `localhost`.
fn hints(line: &str) -> Vec<Hint> {
    static ANSI: OnceLock<Regex> = OnceLock::new();
    static URL: OnceLock<Regex> = OnceLock::new();
    let ansi = ANSI.get_or_init(|| {
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)").unwrap()
    });
    let url = URL.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(https?)://(localhost|127\.0\.0\.1|\[::1\]|0\.0\.0\.0|\[::\])(?::(\d{1,5}))?([/?#][^\s"'<>`]*)?"#,
        )
        .unwrap()
    });
    let clean = ansi.replace_all(line, "");
    url.captures_iter(&clean)
        .filter_map(|c| {
            let scheme = c[1].to_ascii_lowercase();
            let host = match &c[2] {
                "0.0.0.0" | "[::]" => "localhost",
                host => host,
            };
            let port: u16 = match c.get(3) {
                Some(port) => port.as_str().parse().ok().filter(|p| *p > 0)?,
                None if scheme == "https" => 443,
                None => 80,
            };
            let rest = c
                .get(4)
                .map_or("", |m| m.as_str())
                .trim_end_matches(['.', ',', ')', ']', ';', ':', '!']);
            let rest = if rest.starts_with('/') {
                rest.to_string()
            } else {
                format!("/{rest}")
            };
            let shown_port = c.get(3).map(|_| format!(":{port}")).unwrap_or_default();
            Some(Hint {
                url: format!("{scheme}://{host}{shown_port}{rest}"),
                port,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn urls(line: &str) -> Vec<String> {
        hints(line).into_iter().map(|h| h.url).collect()
    }

    #[test]
    fn printed_urls_are_found_and_cleaned() {
        assert_eq!(
            urls("  \x1b[32m➜\x1b[39m  \x1b[1mLocal\x1b[22m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[22m/\x1b[39m\n"),
            ["http://localhost:5173/"]
        );
        assert_eq!(
            urls("Server listening on http://0.0.0.0:3000."),
            ["http://localhost:3000/"]
        );
        assert_eq!(
            urls("open http://127.0.0.1:8888/lab?token=abc123 or https://[::1]:8443"),
            [
                "http://127.0.0.1:8888/lab?token=abc123",
                "https://[::1]:8443/"
            ]
        );
        assert_eq!(hints("  Local: http://localhost:4321/docs/")[0].port, 4321);
        assert!(urls("Network: http://192.168.1.5:5173/ and https://example.com:80/").is_empty());
    }

    #[test]
    fn a_dead_program_replays_as_stopped() {
        let app = |pid, url: &str| TimedEvent {
            at: 0,
            event: Event::LocalApp {
                pid,
                url: url.into(),
                running: true,
            },
        };
        lock(live()).insert((7, "http://localhost:7/".into()));
        let mut history = [
            app(7, "http://localhost:7/"),
            app(4_000_001, "http://localhost:9/"),
        ];
        settle(&mut history);
        let running: Vec<bool> = history
            .iter()
            .map(|t| matches!(t.event, Event::LocalApp { running: true, .. }))
            .collect();
        assert_eq!(running, [true, false]);
        lock(live()).remove(&(7, "http://localhost:7/".into()));
    }

    #[tokio::test]
    async fn a_printed_url_on_a_listened_port_is_announced_once_then_stopped() {
        // This test process is the watched program: it listens, and prints its URL in pieces.
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        let events: Arc<Mutex<Vec<Event>>> = Arc::default();
        let sink = events.clone();
        let watch = watch(
            Some(std::process::id()),
            Arc::new(move |e| lock(&sink).push(e)),
        )
        .unwrap();
        watch.output("docs at http://localhost:1/ (not served)\n  Local: http://local");
        watch.output(&format!("host:\x1b[1m{port}\x1b[22m/app\n"));

        let apps = || -> Vec<(String, bool)> {
            lock(&events)
                .iter()
                .filter_map(|e| match e {
                    Event::LocalApp { pid, url, running } if *pid == std::process::id() => {
                        Some((url.clone(), *running))
                    }
                    _ => None,
                })
                .collect()
        };
        let url = format!("http://localhost:{port}/app");
        let started = Instant::now();
        while apps().is_empty() && started.elapsed() < Duration::from_secs(20) {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        tokio::time::sleep(TICK * 2).await;
        assert_eq!(apps(), [(url.clone(), true)]);
        assert!(lock(live()).contains(&(std::process::id(), url.clone())));

        watch.end();
        assert_eq!(apps(), [(url.clone(), true), (url.clone(), false)]);
        assert!(!lock(live()).contains(&(std::process::id(), url)));
        drop(server);
    }
}
