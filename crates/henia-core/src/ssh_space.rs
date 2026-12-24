//! Henia on the user's own Linux server. Everything goes through the system's `ssh` with
//! the user's own settings and key agent: Henia reads no private key, asks for no password
//! and never accepts a server's key by itself. The core there listens on 127.0.0.1 behind
//! its own key and is reached through a forwarded port.
//!
//! The server's side is `ssh_space.py`, sent over the standard input for each action, so
//! nothing of a request is part of a command line.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use henia_protocol::{
    Event, ResponseData, Space, SpaceEngine, SpaceProject, SshAction, SshCheck, SshProblem,
    SshRemoval, SshServer,
};
use regex::Regex;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio_tungstenite::tungstenite;
use tokio_util::sync::CancellationToken;

use crate::app::Shared;
use crate::office_update::Verified;
use crate::{lock, new_id, spaces};

pub(crate) const ADAPTER: &str = "ssh";
const SCHEME: &str = "ssh://";
/// Never looked up: the bridge wants every request to name the origin it was set up with.
const ORIGIN: &str = "https://ssh.henia.invalid";
/// What the server's shell is asked to run: constant, and plain to every shell.
const LOADER: &str =
    r#"python3 -I -c "import sys;i=sys.stdin.buffer;exec(i.read(int(i.readline())).decode())""#;
const QUICK: Duration = Duration::from_secs(90);
const UPLOAD: Duration = Duration::from_secs(20 * 60);
const TUNNEL_READY: Duration = Duration::from_secs(25);
/// How long a lost connection is tried again before the user hears of it.
const RETRY: Duration = Duration::from_secs(40);
const MAX_SAID: usize = 1024 * 1024;
const MAX_MESSAGE: usize = 48 << 20;

/// Tests use a client, settings and a package of their own, never the user's.
#[derive(Clone)]
pub struct Stand {
    pub program: PathBuf,
    /// Arguments in front of all others, such as `-F` with a settings file.
    pub args: Vec<String>,
    pub config: PathBuf,
}

fn stand() -> &'static Mutex<Option<Stand>> {
    static STAND: OnceLock<Mutex<Option<Stand>>> = OnceLock::new();
    STAND.get_or_init(Default::default)
}

pub fn set_ssh_for_tests(new: Stand) {
    *lock(stand()) = Some(new);
}

/// The system's own client. Another one on the path, such as Git's, does not know the
/// key agent of Windows.
fn program() -> (PathBuf, Vec<String>) {
    if let Some(stand) = lock(stand()).clone() {
        return (stand.program, stand.args);
    }
    let system = cfg!(windows)
        .then(|| std::env::var_os("SystemRoot"))
        .flatten()
        .map(|root| PathBuf::from(root).join("System32/OpenSSH/ssh.exe"))
        .filter(|path| path.is_file());
    (system.unwrap_or_else(|| "ssh".into()), Vec::new())
}

fn settings_file() -> Option<PathBuf> {
    match lock(stand()).clone() {
        Some(stand) => Some(stand.config),
        None => Some(dirs::home_dir()?.join(".ssh/config")),
    }
}

// ---------------------------------------------------------------------------------------
// Names

/// A host of the user's settings or an address, with a user name at most. Nothing that
/// could be an option, a second word or a part of a command.
pub(crate) fn host_fits(host: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[A-Za-z0-9_][A-Za-z0-9._-]{0,63}@)?[A-Za-z0-9_][A-Za-z0-9._-]{0,252}\z")
            .expect("host pattern")
    });
    NAME.is_match(host)
}

pub(crate) fn address(url: &str) -> Result<String, String> {
    let host = url.trim();
    let host = host.strip_prefix(SCHEME).unwrap_or(host);
    match host_fits(host) {
        true => Ok(format!("{SCHEME}{host}")),
        false => Err(text(SshProblem::BadHost).into()),
    }
}

fn host_of(space: &Space) -> Result<String, String> {
    let host = space.url.strip_prefix(SCHEME).unwrap_or_default();
    match host_fits(host) {
        true => Ok(host.into()),
        false => Err(text(SshProblem::BadHost).into()),
    }
}

/// The names of the user's ssh settings, without patterns. Included files too, as ssh
/// itself reads them.
fn hosts() -> Vec<String> {
    let Some(file) = settings_file() else {
        return Vec::new();
    };
    let mut found = Vec::new();
    read_hosts(&file, &mut found, 0);
    found
}

fn read_hosts(file: &std::path::Path, found: &mut Vec<String>, depth: u8) {
    let small = std::fs::metadata(file).is_ok_and(|m| m.is_file() && m.len() < 1024 * 1024);
    let Some(text) = small
        .then(|| std::fs::read_to_string(file).ok())
        .flatten()
        .filter(|_| depth < 4)
    else {
        return;
    };
    for line in text.lines() {
        let line = line.trim();
        let (word, rest) = line
            .split_once(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or((line, ""));
        let values = rest
            .trim_start_matches(|c: char| c.is_whitespace() || c == '=')
            .split_whitespace()
            .map(|v| v.trim_matches('"'));
        if word.eq_ignore_ascii_case("host") {
            for name in values.filter(|v| host_fits(v)) {
                if found.len() < 500 && !found.iter().any(|f| f == name) {
                    found.push(name.into());
                }
            }
        } else if word.eq_ignore_ascii_case("include") {
            for value in values {
                let path = match value.strip_prefix("~/") {
                    Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
                    // Relative ones stand beside the user's settings.
                    None => file.parent().unwrap_or(file).join(value),
                };
                for file in matching(&path) {
                    read_hosts(&file, found, depth + 1);
                }
            }
        }
    }
}

/// Files a path with a pattern in its last part means.
fn matching(path: &std::path::Path) -> Vec<PathBuf> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    if !name.contains(['*', '?', '[']) {
        return vec![path.into()];
    }
    let Ok(pattern) = globset::Glob::new(&name).map(|g| g.compile_matcher()) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(path.parent().unwrap_or(path))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| pattern.is_match(e.file_name()))
        .map(|e| e.path())
        .collect();
    files.sort();
    files.truncate(50);
    files
}

// ---------------------------------------------------------------------------------------
// Running ssh

/// Options that stand whatever the user's settings say: no questions, no unknown server,
/// nothing run or shared beside what is asked for.
fn options() -> Vec<String> {
    [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "UpdateHostKeys=no",
        "RemoteCommand=none",
        "PermitLocalCommand=no",
        "ForwardAgent=no",
        "ForwardX11=no",
        "ControlMaster=no",
        "ControlPath=none",
        "ConnectTimeout=15",
        "ServerAliveInterval=15",
        "ServerAliveCountMax=3",
    ]
    .iter()
    .flat_map(|o| ["-o".to_string(), o.to_string()])
    .collect()
}

fn command(host: &str, more: &[&str], remote: Option<&str>) -> Command {
    let (program, first) = program();
    let mut command = Command::new(program);
    crate::process::hide_window(&mut command);
    command
        .args(first)
        .args(options())
        .args(more)
        // What follows is a name, whatever it looks like.
        .args(["--", host])
        .args(remote)
        .env_remove("SSH_ASKPASS")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

#[derive(Debug, Default)]
struct Said {
    code: i32,
    out: String,
    err: String,
}

/// Why something did not work: known, or in the program's own words.
#[derive(Debug, Clone, PartialEq)]
struct Trouble {
    problem: SshProblem,
    detail: String,
    fingerprint: Option<String>,
}

impl Trouble {
    fn new(problem: SshProblem, detail: impl Into<String>) -> Self {
        Self {
            problem,
            detail: detail.into(),
            fingerprint: None,
        }
    }

    fn text(&self) -> String {
        match (self.problem, self.detail.trim()) {
            (SshProblem::Other, "") => "The server did not answer as expected.".into(),
            (SshProblem::Other, detail) => detail.into(),
            (problem, "") => text(problem).into(),
            (problem, detail) => format!("{} ({detail})", text(problem)),
        }
    }
}

fn text(problem: SshProblem) -> &'static str {
    match problem {
        SshProblem::NoSsh => "This computer has no ssh.",
        SshProblem::BadHost => "This is not a name of a host.",
        SshProblem::UnknownKey => "The key of this server is not known yet. Connect once in a terminal and compare it.",
        SshProblem::ChangedKey => "The key of this server is another one than before. Do not connect until you know why.",
        SshProblem::Auth => "The server did not accept your key. Add it to the key agent, or name it in the ssh settings.",
        SshProblem::Unreachable => "The server cannot be reached.",
        SshProblem::NotLinux => "The server does not run Linux.",
        SshProblem::Arch => "Henia runs on 64-bit x86 servers only.",
        SshProblem::NoPython => "The server has no python3.",
        SshProblem::OldPython => "The server needs Python 3.9 or newer.",
        SshProblem::OldSystem => "The system of this server is too old for Henia.",
        SshProblem::NoSpace => "There is not enough free space in the home folder.",
        SshProblem::Home => "The home folder on the server is not safe to use.",
        SshProblem::Other => "The server did not answer as expected.",
    }
}

async fn read_some(stream: Option<impl AsyncRead + Unpin>) -> String {
    let mut kept = Vec::new();
    if let Some(stream) = stream {
        let mut stream = stream.take(MAX_SAID as u64);
        let _ = stream.read_to_end(&mut kept).await;
        // A program that says more must not wait for a reader.
        let _ = tokio::io::copy(&mut stream.into_inner(), &mut tokio::io::sink()).await;
    }
    String::from_utf8_lossy(&kept).into_owned()
}

async fn finish(mut command: Command, input: Vec<u8>, limit: Duration) -> Result<Said, Trouble> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Trouble::new(SshProblem::NoSsh, ""),
        _ => Trouble::new(SshProblem::Other, format!("Cannot run ssh: {e}")),
    })?;
    let stdin = child.stdin.take();
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let write = async {
            if let Some(mut stdin) = stdin {
                let _ = stdin.write_all(&input).await;
                let _ = stdin.shutdown().await;
            }
        };
        let (_, out, err, status) =
            tokio::join!(write, read_some(out), read_some(err), child.wait());
        Said {
            code: status.ok().and_then(|s| s.code()).unwrap_or(-1),
            out,
            err,
        }
    };
    tokio::time::timeout(limit, work)
        .await
        .map_err(|_| Trouble::new(SshProblem::Unreachable, "no answer in time"))
}

/// The last lines of what ssh said, without its own debugging.
fn short(said: &str) -> String {
    let lines: Vec<&str> = said
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !["debug", "@@", "OpenSSH_"].iter().any(|n| l.starts_with(n)))
        .collect();
    let tail = lines[lines.len().saturating_sub(3)..].join(" ");
    crate::evidence::hide_known_credentials(&tail.chars().take(300).collect::<String>())
}

/// What an end with an error means.
fn trouble(said: &Said) -> Trouble {
    static KEY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"Server host key: (\S+ SHA256:[A-Za-z0-9+/=]+)").expect("key pattern")
    });
    let err = &said.err;
    let has = |words: &[&str]| words.iter().any(|w| err.contains(w));
    let problem = if has(&["REMOTE HOST IDENTIFICATION HAS CHANGED"]) {
        SshProblem::ChangedKey
    } else if has(&["Host key verification failed", "host key is known for"]) {
        SshProblem::UnknownKey
    } else if has(&["Permission denied", "Too many authentication failures"]) {
        SshProblem::Auth
    } else if has(&[
        "Could not resolve hostname",
        "Connection refused",
        "Connection timed out",
        "Operation timed out",
        "No route to host",
        "Network is unreachable",
        "Connection reset",
        "Connection closed",
        "Broken pipe",
        "not responding",
        // The line broke before the server introduced itself.
        "exchange_identification",
        "banner exchange",
    ]) {
        SshProblem::Unreachable
    } else if said.code == 127 || has(&["python3: command not found", "python3: not found"]) {
        SshProblem::NoPython
    } else {
        SshProblem::Other
    };
    let shows_key = matches!(problem, SshProblem::ChangedKey | SshProblem::UnknownKey);
    Trouble {
        problem,
        detail: match shows_key || problem == SshProblem::NoPython {
            true => String::new(),
            false => short(err),
        },
        // Through a jump host both keys are named: the server's comes last.
        fingerprint: shows_key
            .then(|| KEY.captures_iter(err).last().map(|c| c[1].to_string()))
            .flatten(),
    }
}

/// Everything the server runs, as one text. What a request says stands in it as a quoted
/// value, never as code.
fn program_text(request: &Value, nonce: &str, package: usize) -> String {
    let quoted = |text: &str| json!(text.replace("\r\n", "\n")).to_string();
    let mut inner = String::new();
    for (name, texts) in [
        ("service", &[include_str!("space_service.py")][..]),
        ("update", &[include_str!("office_update.py")]),
        (
            "job",
            &[
                include_str!("space_update.py"),
                include_str!("space_restart.py"),
            ],
        ),
    ] {
        inner.push_str(&format!("{name}=types.ModuleType('henia_{name}')\n"));
        for text in texts {
            inner.push_str(&format!("exec({},{name}.__dict__)\n", quoted(text)));
        }
    }
    inner.push_str(&format!(
        "here=types.ModuleType('henia_ssh')\nhere.__dict__.update(service=service,update=update,job=job)\nexec({},here.__dict__)\n_say(here.main(json.loads({}),i.read({package})))\n",
        quoted(include_str!("ssh_space.py")),
        quoted(&request.to_string()),
    ));
    // An old Python must be able to read the outer part, to say that it is old.
    format!(
        "import sys,types,json\ndef _say(v): print('\\n@@henia-{nonce} '+json.dumps(v)); sys.stdout.flush()\nif sys.version_info<(3,9): _say({{'error':'old_python'}})\nelse: exec({})\n",
        quoted(&inner)
    )
}

/// One action on the server.
async fn act(
    host: &str,
    request: Value,
    package: &[u8],
    limit: Duration,
    verbose: bool,
) -> Result<Value, Trouble> {
    if !host_fits(host) {
        return Err(Trouble::new(SshProblem::BadHost, ""));
    }
    let nonce = new_id();
    let program = program_text(&request, &nonce, package.len());
    let mut input = format!("{}\n", program.len()).into_bytes();
    input.extend_from_slice(program.as_bytes());
    input.extend_from_slice(package);
    let mut more = vec!["-T", "-o", "ClearAllForwardings=yes"];
    if verbose {
        // Only this way ssh names the key of a server it refuses.
        more.push("-v");
    }
    let said = finish(command(host, &more, Some(LOADER)), input, limit).await?;
    // The shell there may greet: only the marked line is the answer.
    let mark = format!("@@henia-{nonce} ");
    let answer = said
        .out
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix(&mark))
        .and_then(|l| serde_json::from_str::<Value>(l).ok());
    let Some(answer) = answer else {
        return Err(trouble(&said));
    };
    match answer["error"].as_str() {
        Some(code) => Err(refused(code, answer["detail"].as_str().unwrap_or_default())),
        None => Ok(answer),
    }
}

/// What the script on the server says.
fn refused(code: &str, detail: &str) -> Trouble {
    if let Ok(problem) = serde_json::from_value::<SshProblem>(json!(code)) {
        return Trouble::new(problem, detail);
    }
    let text = match code {
        "not_installed" => "Henia is not installed on this server.",
        "installed_already" => "Henia is on this server already. Connect to it.",
        "asset_mismatch" | "member_mismatch" | "invalid_archive" => {
            "The package arrived damaged. Try again."
        }
        "stop_failed" => "Henia on the server did not stop.",
        "incompatible_old_core" => {
            "This version cannot take over the data of the one on the server. Update Henia step by step, or remove it there and install it again."
        }
        "update_rolled_back" => {
            "The new version did not start on the server. The old one is back and works."
        }
        "no_folder" => "There is no such folder on the server.",
        "folder_outside_home" => "Choose a folder inside the home folder of the server.",
        "listener_ambiguous" => {
            "The port of Henia on the server is taken by another program."
        }
        "hash_mismatch" | "damaged" | "config_missing" | "invalid_config" => {
            "Henia's folder on the server was changed or is damaged. Remove it and install it again."
        }
        _ => {
            return Trouble::new(
                SshProblem::Other,
                format!("Henia on the server answered: {code} {detail}").trim_end(),
            )
        }
    };
    Trouble::new(SshProblem::Other, text)
}

// ---------------------------------------------------------------------------------------
// The tunnel and what goes through it

/// A forwarded port to the core of one server.
struct Link {
    port: u16,
    token: String,
    /// Ends when ssh ends, and ends ssh.
    stop: CancellationToken,
    /// What the interface hears when it ends: after a lost line it connects again by
    /// itself, after an end the user asked for it does not.
    code: AtomicU32,
}

const LOST: u32 = 1006;
const ENDED: u32 = 1000;

impl Drop for Link {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct Channel {
    send: tokio::sync::mpsc::Sender<String>,
    stop: CancellationToken,
}

#[derive(Default)]
pub struct Servers {
    links: Mutex<HashMap<String, Arc<Link>>>,
    /// One connection or change of a server at a time.
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    channels: Mutex<HashMap<String, Channel>>,
}

impl Servers {
    fn gate(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        lock(&self.gates).entry(id.into()).or_default().clone()
    }

    fn live(&self, id: &str) -> Option<Arc<Link>> {
        lock(&self.links)
            .get(id)
            .filter(|l| !l.stop.is_cancelled())
            .cloned()
    }

    /// Whether the end of the line that comes is wanted.
    fn expect_end(&self, id: &str, wanted: bool) {
        if let Some(link) = self.live(id) {
            link.code
                .store(if wanted { ENDED } else { LOST }, Ordering::SeqCst);
        }
    }

    /// Ends the tunnel and the channels of a server. The core there works on.
    pub(crate) fn close(&self, id: &str) {
        self.expect_end(id, true);
        self.drop_link(id);
    }

    fn drop_link(&self, id: &str) {
        if let Some(link) = lock(&self.links).remove(id) {
            link.stop.cancel();
        }
    }

    pub(crate) fn close_all(&self) {
        let ids: Vec<String> = lock(&self.links).keys().cloned().collect();
        for id in ids {
            self.close(&id);
        }
    }

    pub(crate) fn close_channel(&self, connection_id: &str) {
        if let Some(channel) = lock(&self.channels).get(connection_id) {
            channel.stop.cancel();
        }
    }
}

fn client() -> reqwest::Client {
    static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("http client")
    });
    CLIENT.clone()
}

async fn healthy(port: u16) -> bool {
    let answer = client()
        .get(format!("http://127.0.0.1:{port}/health"))
        .header("Origin", ORIGIN)
        .timeout(Duration::from_secs(5))
        .send()
        .await;
    match answer {
        Ok(answer) if answer.status().is_success() => answer
            .json::<Value>()
            .await
            .is_ok_and(|v| v["service"] == "henia-office" && v["protected"] == true),
        _ => false,
    }
}

/// Opens the tunnel and waits until the core answers through it. `None`: the tunnel stands,
/// nothing answers at its end.
async fn tunnel(host: &str, there: u16, token: &str) -> Result<Option<Arc<Link>>, Trouble> {
    let port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map_err(|e| Trouble::new(SshProblem::Other, e.to_string()))?
        .port();
    let forward = format!("127.0.0.1:{port}:127.0.0.1:{there}");
    // The user's settings may forward ports too, and a terminal may hold them already: that
    // must not end this tunnel. Whether our own port works is seen below.
    let more = ["-N", "-T", "-o", "ExitOnForwardFailure=no", "-L", &forward];
    let mut child = command(host, &more, None)
        .spawn()
        .map_err(|_| Trouble::new(SshProblem::NoSsh, ""))?;
    let said = tokio::spawn(read_some(child.stderr.take()));
    let deadline = tokio::time::Instant::now() + TUNNEL_READY;
    let mut open_since = None;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(trouble(&Said {
                code: status.code().unwrap_or(-1),
                out: String::new(),
                err: said.await.unwrap_or_default(),
            }));
        }
        // The local side opens once ssh is signed in: from then on the core has a moment.
        if open_since.is_none()
            && tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
        {
            open_since = Some(tokio::time::Instant::now());
        }
        if open_since.is_some() && healthy(port).await {
            break;
        }
        if open_since.is_some_and(|at| at.elapsed() > Duration::from_secs(3)) {
            let _ = child.kill().await;
            return Ok(None);
        }
        if tokio::time::Instant::now() > deadline {
            let _ = child.kill().await;
            return Err(Trouble::new(SshProblem::Unreachable, "no answer in time"));
        }
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
    let link = Arc::new(Link {
        port,
        token: token.into(),
        stop: CancellationToken::new(),
        code: AtomicU32::new(LOST),
    });
    tokio::spawn(hold(child, link.stop.clone()));
    Ok(Some(link))
}

async fn hold(mut child: Child, stop: CancellationToken) {
    tokio::select! {
        _ = child.wait() => stop.cancel(),
        _ = stop.cancelled() => {
            let _ = child.kill().await;
        }
    }
}

fn secret_key(space: &Space) -> String {
    crate::space_runtime::key(&space.id)
}

/// The port and the key of the core as they were last time.
fn remembered(shared: &Shared, space: &Space) -> Option<(u16, String)> {
    let port = space
        .runtime_url
        .as_deref()?
        .rsplit_once(':')?
        .1
        .trim_end_matches('/')
        .parse()
        .ok()?;
    Some((port, shared.secrets.get(&secret_key(space))?))
}

/// Keeps where the core listens and its key.
fn remember(shared: &Shared, space_id: &str, answer: &Value) -> Result<(u16, String), String> {
    let wrong = "The server did not answer as expected.";
    let port = answer["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p >= 1024)
        .ok_or(wrong)?;
    let token = answer["token"]
        .as_str()
        .filter(|t| {
            (40..=128).contains(&t.len())
                && t.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .ok_or(wrong)?;
    let mut space = spaces::profile(&shared.store, space_id)?;
    let url = format!("http://127.0.0.1:{port}");
    if space.runtime_url.as_deref() != Some(&url) {
        space.runtime_url = Some(url);
        spaces::keep(&shared.store, space.clone())?;
    }
    shared.secrets.set(&secret_key(&space), Some(token))?;
    Ok((port, token.into()))
}

async fn connect_once(shared: &Shared, space: &Space) -> Result<Arc<Link>, Trouble> {
    let host = host_of(space).map_err(|_| Trouble::new(SshProblem::BadHost, ""))?;
    if let Some((port, token)) = remembered(shared, space) {
        if let Some(link) = tunnel(&host, port, &token).await? {
            // Another program may have taken the port: the key tells.
            if call(&link, &json!({ "op": "runtime_info" })).await.is_ok() {
                return Ok(link);
            }
        }
    }
    // Nothing answers there: after a restart of the server it has to be started again.
    let answer = act(&host, json!({ "action": "start" }), &[], QUICK, false).await?;
    let (port, token) =
        remember(shared, &space.id, &answer).map_err(|e| Trouble::new(SshProblem::Other, e))?;
    match tunnel(&host, port, &token).await? {
        Some(link) => Ok(link),
        None if answer["state"] == "started" => Err(Trouble::new(
            SshProblem::Other,
            "The server ends your programs when you sign out. Run `loginctl enable-linger` there once, then connect again.",
        )),
        None => Err(Trouble::new(
            SshProblem::Other,
            "The server does not allow forwarding a port over ssh.",
        )),
    }
}

/// The tunnel of a space, opened again when it was lost. A server that is away is tried
/// for a while: a laptop that wakes up has no network yet.
async fn link(shared: &Shared, space: &Space, patient: bool) -> Result<Arc<Link>, String> {
    let gate = shared.servers.gate(&space.id);
    let _one = gate.lock().await;
    let until = tokio::time::Instant::now() + RETRY;
    let mut pause = Duration::from_secs(1);
    loop {
        if let Some(link) = shared.servers.live(&space.id) {
            return Ok(link);
        }
        // Changed or deleted meanwhile.
        let space = spaces::profile(&shared.store, &space.id)?;
        match connect_once(shared, &space).await {
            Ok(link) => {
                lock(&shared.servers.links).insert(space.id.clone(), link.clone());
                return Ok(link);
            }
            Err(trouble)
                if patient
                    && trouble.problem == SshProblem::Unreachable
                    && tokio::time::Instant::now() + pause < until =>
            {
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(Duration::from_secs(8));
            }
            Err(trouble) => return Err(trouble.text()),
        }
    }
}

async fn call(link: &Link, body: &Value) -> Result<Value, String> {
    let lost = |_| "The connection to the server was lost. Connect again.".to_string();
    let answer = client()
        .post(format!("http://127.0.0.1:{}/rpc", link.port))
        .bearer_auth(&link.token)
        .header("Origin", ORIGIN)
        .timeout(Duration::from_secs(30))
        .json(body)
        .send()
        .await
        .map_err(lost)?;
    let ok = answer.status().is_success();
    let value: Value = answer.json().await.map_err(lost)?;
    if ok {
        return Ok(value["result"].clone());
    }
    let error = value["error"].as_str().unwrap_or("The server refused.");
    Err(error.chars().take(300).collect())
}

/// One request to the bridge on the server.
pub(crate) async fn rpc(shared: &Shared, space: &Space, body: &Value) -> Result<Value, String> {
    let link = link(shared, space, false).await?;
    let answer = call(&link, body).await;
    if answer.is_err() && !healthy(link.port).await {
        // Half open: ssh has not noticed yet. The next request opens a new one.
        link.stop.cancel();
    }
    answer
}

/// A tunnel that has just answered, for the start of a connection: one that broke a moment
/// ago is opened again.
async fn fresh_link(shared: &Shared, space: &Space) -> Result<Arc<Link>, String> {
    let link = self::link(shared, space, true).await?;
    if healthy(link.port).await {
        return Ok(link);
    }
    link.stop.cancel();
    self::link(shared, space, true).await
}

pub(crate) async fn sync_policy(shared: &Shared, space: &Space) -> Result<(), String> {
    let body = json!({ "op": "set_policy", "policy": space.policy });
    match rpc(shared, space, &body).await?["saved"] == true {
        true => Ok(()),
        false => Err("The workspace rules could not be saved.".into()),
    }
}

/// Connects a space that is set up, and reads what the server has.
pub(crate) async fn connect(shared: &Shared, space_id: &str) -> Result<Space, String> {
    let space = spaces::profile(&shared.store, space_id)?;
    fresh_link(shared, &space).await?;
    let space = spaces::profile(&shared.store, space_id)?;
    let status = rpc(shared, &space, &json!({ "op": "status" })).await?;
    sync_policy(shared, &space).await?;
    let mut space = spaces::profile(&shared.store, space_id)?;
    space.connected = true;
    space.engines = status["engines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(SpaceEngine {
                id: e["name"].as_str()?.into(),
                name: e["name"].as_str()?.into(),
                executable: e["path"].as_str()?.into(),
                version: e["version"].as_str().map(str::to_string),
                protocol: e["kind"].as_str().map(str::to_string),
            })
        })
        .collect();
    spaces::keep(&shared.store, space.clone())?;
    Ok(space)
}

/// Opens a channel to the core, as the interface of a space speaks to it.
pub(crate) async fn open(
    shared: &Arc<Shared>,
    space: &Space,
    connection_id: &str,
) -> Result<(), String> {
    if lock(&shared.servers.channels).contains_key(connection_id) {
        return Ok(());
    }
    let link = fresh_link(shared, space).await?;
    sync_policy(shared, space).await?;
    let failed = |e: String| format!("The workspace runtime connection failed: {e}");
    let mut request = tungstenite::client::IntoClientRequest::into_client_request(format!(
        "ws://127.0.0.1:{}/core?trace={connection_id}",
        link.port
    ))
    .map_err(|e| failed(e.to_string()))?;
    let headers = request.headers_mut();
    headers.insert("Origin", ORIGIN.parse().expect("constant header"));
    headers.insert(
        "Sec-WebSocket-Protocol",
        format!("henia-office, auth.{}", link.token)
            .parse()
            .map_err(|_| failed("invalid key".into()))?,
    );
    let limits = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let opening = tokio_tungstenite::connect_async_with_config(request, Some(limits), true);
    let (socket, _) = tokio::time::timeout(Duration::from_secs(15), opening)
        .await
        .map_err(|_| failed("no answer in time".into()))?
        .map_err(|e| failed(e.to_string()))?;

    let (send, mut outgoing) = tokio::sync::mpsc::channel::<String>(64);
    let stop = CancellationToken::new();
    lock(&shared.servers.channels).insert(
        connection_id.into(),
        Channel {
            send,
            stop: stop.clone(),
        },
    );
    let (shared, space_id, connection_id) =
        (shared.clone(), space.id.clone(), connection_id.to_string());
    tokio::spawn(async move {
        let (mut to, mut from) = socket.split();
        // Kept until the channel ends, so the tunnel is not closed under it.
        let link = link;
        let code = loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => {
                    let _ = tokio::time::timeout(Duration::from_secs(2), to.close()).await;
                    break ENDED;
                }
                _ = link.stop.cancelled() => break link.code.load(Ordering::SeqCst),
                data = outgoing.recv() => {
                    let Some(data) = data else { break ENDED };
                    if to.send(tungstenite::Message::text(data)).await.is_err() {
                        break link.code.load(Ordering::SeqCst);
                    }
                }
                message = from.next() => match message {
                    Some(Ok(tungstenite::Message::Text(data))) => {
                        shared.spaces.publish(
                            &shared,
                            Event::SpaceCoreMessage {
                                space_id: space_id.clone(),
                                connection_id: connection_id.clone(),
                                data: data.to_string(),
                            },
                        );
                    }
                    Some(Ok(tungstenite::Message::Close(_)) | Err(_)) | None => {
                        break link.code.load(Ordering::SeqCst)
                    }
                    Some(Ok(_)) => {}
                },
            }
        };
        lock(&shared.servers.channels).remove(&connection_id);
        shared.spaces.publish(
            &shared,
            Event::SpaceCoreClosed {
                space_id,
                connection_id,
                code,
            },
        );
    });
    Ok(())
}

pub(crate) async fn send(shared: &Shared, connection_id: &str, data: String) -> Result<(), String> {
    let to = lock(&shared.servers.channels)
        .get(connection_id)
        .map(|c| c.send.clone());
    to.ok_or("Reconnect the workspace runtime.")?
        .send(data)
        .await
        .map_err(|_| "Reconnect the workspace runtime.".into())
}

// ---------------------------------------------------------------------------------------
// Looking, installing, updating, removing

pub(crate) async fn list() -> Vec<String> {
    tokio::task::spawn_blocking(hosts).await.unwrap_or_default()
}

pub(crate) async fn check(host: &str) -> SshCheck {
    let host = host.trim().to_string();
    let answer = act(&host, json!({ "action": "check" }), &[], QUICK, true).await;
    let word = |v: &Value| v.as_str().map(str::to_string);
    match answer {
        Ok(found) => SshCheck {
            problem: serde_json::from_value(found["problem"].clone())
                .unwrap_or(Some(SshProblem::Other)),
            detail: word(&found["detail"]),
            system: word(&found["system"]),
            free_mb: found["free_mb"]
                .as_u64()
                .and_then(|n| u32::try_from(n).ok()),
            installed: word(&found["installed"]),
            host,
            ..Default::default()
        },
        Err(trouble) => SshCheck {
            host,
            problem: Some(trouble.problem),
            fingerprint: trouble.fingerprint,
            detail: Some(trouble.detail).filter(|d| !d.is_empty()),
            ..Default::default()
        },
    }
}

/// The package of this version, checked against its signature here and again on the server.
async fn package(shared: &Shared) -> Result<(Verified, Vec<u8>), String> {
    let (verified, bytes) = crate::office_update::package(shared).await?;
    match verified.matches_asset(&bytes) {
        true => Ok((verified, bytes)),
        false => Err("The package for the server does not match its signature.".into()),
    }
}

fn server(found: &Value) -> SshServer {
    SshServer {
        installed: found["installed"].as_str().map(str::to_string),
        offered: env!("CARGO_PKG_VERSION").into(),
        running: found["running"] == true,
        busy: found["busy"] == true,
        found: serde_json::from_value(found["found"].clone()).unwrap_or_default(),
        removal: None,
    }
}

pub(crate) async fn run(
    shared: &Arc<Shared>,
    space_id: &str,
    action: SshAction,
) -> Result<ResponseData, String> {
    let space = spaces::profile(&shared.store, space_id)?;
    if space.adapter != ADAPTER {
        return Err("This space is not a server reached over ssh.".into());
    }
    let host = host_of(&space)?;
    let said = |t: Trouble| t.text();
    let done = |server: SshServer| -> Result<ResponseData, String> {
        Ok(ResponseData::SshServer {
            server,
            space: spaces::profile(&shared.store, space_id)?,
        })
    };
    let look = || async {
        let request = json!({ "action": "look" });
        act(&host, request, &[], QUICK, false)
            .await
            .map(|v| server(&v))
            .map_err(said)
    };
    match action {
        SshAction::Look => done(look().await?),
        SshAction::Install | SshAction::Update { .. } => {
            let update = matches!(action, SshAction::Update { .. });
            let force = action == SshAction::Update { force: true };
            if update && !force {
                let now = look().await?;
                if now.busy {
                    return done(now);
                }
            }
            let (verified, bytes) = package(shared).await?;
            let gate = shared.servers.gate(space_id);
            {
                let _one = gate.lock().await;
                let request = json!({
                    "action": if update { "update" } else { "install" },
                    "trust": verified, "version": verified.version(), "force": force,
                });
                let answer = act(&host, request, &bytes, UPLOAD, false)
                    .await
                    .map_err(said)?;
                if answer["state"] != "busy" {
                    shared.servers.drop_link(space_id);
                    remember(shared, space_id, &answer)?;
                }
            }
            done(look().await?)
        }
        SshAction::Stop { force } => {
            let gate = shared.servers.gate(space_id);
            {
                let _one = gate.lock().await;
                let request = json!({ "action": "stop", "force": force });
                // The interface must not start again what the user has just stopped.
                shared.servers.expect_end(space_id, true);
                let answer = act(&host, request, &[], QUICK, false).await;
                if answer.as_ref().is_ok_and(|a| a["state"] == "stopped") {
                    shared.servers.close(space_id);
                } else {
                    shared.servers.expect_end(space_id, false);
                }
                answer.map_err(said)?;
            }
            done(look().await?)
        }
        SshAction::Preview => {
            let request = json!({ "action": "preview" });
            let found = act(&host, request, &[], QUICK, false).await.map_err(said)?;
            let mut now = look().await?;
            let removal: SshRemoval = serde_json::from_value(found).map_err(|e| e.to_string())?;
            now.removal = Some(removal);
            done(now)
        }
        SshAction::Remove => {
            let gate = shared.servers.gate(space_id);
            let _one = gate.lock().await;
            shared.servers.close(space_id);
            let request = json!({ "action": "remove" });
            act(&host, request, &[], QUICK * 3, false)
                .await
                .map_err(said)?;
            let mut space = spaces::profile(&shared.store, space_id)?;
            space.runtime_url = None;
            space.connected = false;
            shared.secrets.set(&secret_key(&space), None)?;
            spaces::keep(&shared.store, space)?;
            done(look().await?)
        }
        SshAction::AddProject { path } => {
            if path.trim().is_empty() || path.len() > 4096 || path.contains(['\0', '\n', '\r']) {
                return Err("Name a folder on the server.".into());
            }
            let request = json!({ "action": "project", "path": path.trim() });
            let found = act(&host, request, &[], QUICK, false).await.map_err(said)?;
            let word = |key: &str| found[key].as_str().unwrap_or_default().to_string();
            let project = SpaceProject {
                id: word("path"),
                name: word("name"),
                repo: None,
                path: word("path"),
            };
            let mut space = spaces::profile(&shared.store, space_id)?;
            if !space.projects.iter().any(|p| p.path == project.path) {
                space.projects.push(project);
                spaces::keep(&shared.store, space)?;
            }
            done(look().await?)
        }
        SshAction::DropProject { path } => {
            let mut space = spaces::profile(&shared.store, space_id)?;
            space.projects.retain(|p| p.path != path);
            spaces::keep(&shared.store, space)?;
            done(SshServer {
                offered: env!("CARGO_PKG_VERSION").into(),
                ..Default::default()
            })
        }
    }
}

#[cfg(test)]
#[path = "ssh_space_tests.rs"]
mod tests;
