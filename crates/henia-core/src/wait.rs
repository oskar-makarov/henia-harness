//! `wait_for`: the turn sleeps until a condition holds instead of the agent polling, and
//! the background commands whose output and exit it can wait for.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use henia_protocol::{FileWatch, WaitCondition, WaitState};
use regex::Regex;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::lock;

pub const NAME: &str = "wait_for";
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
pub const MAX_TIMEOUT_SECS: u64 = 4 * 3600;
/// Output kept per background command: its last part.
const JOB_OUTPUT_BYTES: usize = 512 * 1024;
/// Output returned with a result.
const TAIL_CHARS: usize = 3_000;
const JOBS_KEPT: usize = 64;

pub fn def() -> henia_provider::ToolDef {
    henia_provider::ToolDef {
        name: NAME.into(),
        description: "Wait without polling until conditions hold, then go on with the result. \
                      Use it instead of sleeping or checking in a loop: for a dev server's port, \
                      a line in a build's output or a log, a file to appear, a background \
                      process to exit, a URL to answer, a GitHub Actions run, PR checks, \
                      a line from a serial port or an MQTT message. \
                      `all` waits for every condition (else any one is enough). With background: \
                      true the call returns at once and a message tells you the result later."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "conditions": {
                    "type": "array",
                    "minItems": 1,
                    "items": {
                        "type": "object",
                        "properties": {
                            "kind": {
                                "type": "string",
                                "enum": ["port", "output", "file", "process_exit", "http", "github_run", "pr_checks", "serial", "mqtt"]
                            },
                            "port": { "type": ["integer", "string"], "description": "port: the TCP port; serial: the serial port (COM3)" },
                            "host": { "type": "string", "description": "port: the host, 127.0.0.1 by default" },
                            "open": { "type": "boolean", "description": "port: true to wait until it listens (default), false until it stops" },
                            "process_id": { "type": "integer", "description": "output, process_exit: a process started with shell background: true" },
                            "path": { "type": "string", "description": "output: a log file; file: the file or folder" },
                            "pattern": { "type": "string", "description": "output, serial: a regular expression a new line must match; mqtt: the payload" },
                            "topic": { "type": "string", "description": "mqtt: a topic filter, any topic by default" },
                            "change": { "type": "string", "enum": ["changed", "appears", "disappears"], "description": "file" },
                            "url": { "type": "string", "description": "http" },
                            "status": { "type": "integer", "description": "http: the status to wait for, any 2xx by default" },
                            "run_id": { "type": "string", "description": "github_run" },
                            "pr": { "type": "string", "description": "pr_checks: the number or the branch" },
                            "repo": { "type": "string", "description": "github_run, pr_checks: owner/name, the current repository by default" }
                        },
                        "required": ["kind"]
                    }
                },
                "all": { "type": "boolean" },
                "timeout_seconds": { "type": "integer", "description": "600 by default, 14400 at most" },
                "background": { "type": "boolean" }
            },
            "required": ["conditions"]
        }),
    }
}

/// How a wait ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    pub state: WaitState,
    /// One line for the feed and the start of the result.
    pub summary: String,
    /// More for the model: the end of a process's output.
    pub detail: Option<String>,
}

// ---- Waits the user can cancel ----

fn waits() -> &'static Mutex<HashMap<String, CancellationToken>> {
    static WAITS: OnceLock<Mutex<HashMap<String, CancellationToken>>> = OnceLock::new();
    WAITS.get_or_init(Default::default)
}

pub fn register(id: &str) -> CancellationToken {
    let token = CancellationToken::new();
    lock(waits()).insert(id.to_string(), token.clone());
    token
}

pub fn unregister(id: &str) {
    lock(waits()).remove(id);
}

pub fn cancel(id: &str) -> Result<(), String> {
    match lock(waits()).remove(id) {
        Some(token) => {
            token.cancel();
            Ok(())
        }
        None => Err("This wait has already ended.".into()),
    }
}

// ---- Background commands ----

pub struct Job {
    pub pid: u32,
    pub session_id: String,
    output: Mutex<JobOutput>,
    /// `Some` once it exited: the exit code, if it had one.
    exit: Mutex<Option<Option<i32>>>,
}

#[derive(Default)]
struct JobOutput {
    text: String,
    /// Bytes dropped from the front.
    dropped: usize,
}

impl Job {
    /// Everything written so far, counted from the start.
    fn total(&self) -> usize {
        let out = lock(&self.output);
        out.dropped + out.text.len()
    }

    /// What came after `offset`.
    fn since(&self, offset: usize) -> String {
        let out = lock(&self.output);
        let mut start = offset.saturating_sub(out.dropped).min(out.text.len());
        while !out.text.is_char_boundary(start) {
            start += 1;
        }
        out.text[start..].to_string()
    }

    pub fn tail(&self) -> String {
        let text = lock(&self.output).text.clone();
        let count = text.chars().count();
        if count <= TAIL_CHARS {
            return text;
        }
        text.chars().skip(count - TAIL_CHARS).collect()
    }

    pub fn exited(&self) -> Option<Option<i32>> {
        *lock(&self.exit)
    }

    fn push(&self, chunk: &str) {
        let mut out = lock(&self.output);
        out.text.push_str(chunk);
        if out.text.len() > JOB_OUTPUT_BYTES {
            let mut cut = out.text.len() - JOB_OUTPUT_BYTES;
            while !out.text.is_char_boundary(cut) {
                cut += 1;
            }
            out.text.drain(..cut);
            out.dropped += cut;
        }
    }
}

fn jobs() -> &'static Mutex<Vec<Arc<Job>>> {
    static JOBS: OnceLock<Mutex<Vec<Arc<Job>>>> = OnceLock::new();
    JOBS.get_or_init(Default::default)
}

/// Stops the background commands of these sessions that still run.
pub(crate) fn stop_jobs_of(session_ids: &std::collections::HashSet<String>) {
    let pids: Vec<u32> = lock(jobs())
        .iter()
        .filter(|j| j.exited().is_none() && session_ids.contains(&j.session_id))
        .map(|j| j.pid)
        .collect();
    for pid in pids {
        let _ = crate::process::stop(pid);
    }
}

pub fn job(pid: u32) -> Option<Arc<Job>> {
    // The newest first: the system hands a finished command's id to a later one.
    lock(jobs()).iter().rev().find(|j| j.pid == pid).cloned()
}

/// Starts `command` and keeps its output and exit. Returns its process id.
pub fn start_job(mut command: Command, session_id: &str) -> Result<u32, String> {
    let mut child = crate::process::spawn(
        &mut command,
        henia_protocol::ProcessKind::Command,
        "background",
    )
    .map_err(|e| format!("Cannot start the command: {e}"))?;
    let pid = child.id().ok_or("The command ended before it started.")?;
    let job = Arc::new(Job {
        pid,
        session_id: session_id.to_string(),
        output: Mutex::default(),
        exit: Mutex::new(None),
    });
    {
        let mut all = lock(jobs());
        all.push(job.clone());
        // Old finished jobs go first.
        while all.len() > JOBS_KEPT {
            match all.iter().position(|j| j.exited().is_some()) {
                Some(i) => {
                    all.remove(i);
                }
                None => break,
            }
        }
    }
    let pumps: Vec<_> = [
        child
            .stdout
            .take()
            .map(|r| Box::new(r) as Box<dyn AsyncRead + Unpin + Send>),
        child
            .stderr
            .take()
            .map(|r| Box::new(r) as Box<dyn AsyncRead + Unpin + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|reader| tokio::spawn(pump(reader, job.clone())))
    .collect();
    tokio::spawn(async move {
        let status = child.wait().await;
        for pump in pumps {
            let abort = pump.abort_handle();
            if tokio::time::timeout(Duration::from_secs(2), pump)
                .await
                .is_err()
            {
                abort.abort();
            }
        }
        crate::process::unregister(pid);
        *lock(&job.exit) = Some(status.ok().and_then(|s| s.code()));
    });
    Ok(pid)
}

async fn pump(mut reader: Box<dyn AsyncRead + Unpin + Send>, job: Arc<Job>) {
    let mut buffer = [0u8; 4096];
    let mut pending: Vec<u8> = Vec::new();
    loop {
        let read = match reader.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(read) => read,
        };
        pending.extend_from_slice(&buffer[..read]);
        let complete = match std::str::from_utf8(&pending) {
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            _ => pending.len(),
        };
        let chunk = String::from_utf8_lossy(&pending[..complete]).into_owned();
        pending.drain(..complete);
        job.push(&chunk);
    }
}

// ---- GitHub through `gh` ----

type GhRunner = Box<dyn Fn(&[String]) -> Result<Value, String> + Send + Sync>;

fn gh_fake() -> &'static Mutex<Option<GhRunner>> {
    static FAKE: OnceLock<Mutex<Option<GhRunner>>> = OnceLock::new();
    FAKE.get_or_init(Default::default)
}

/// Tests answer for `gh` instead of the real program.
pub fn set_gh_for_tests(runner: Option<GhRunner>) {
    *lock(gh_fake()) = runner;
}

async fn gh_json(args: Vec<String>, root: &Path) -> Result<Value, String> {
    if let Some(fake) = lock(gh_fake()).as_ref() {
        return fake(&args);
    }
    let mut command = Command::new("gh");
    crate::process::hide_window(&mut command);
    let output = command
        .args(&args)
        .current_dir(root)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                "gh (the GitHub CLI) is not installed, so GitHub runs cannot be waited for."
                    .to_string()
            }
            _ => format!("Cannot run gh: {e}"),
        })?;
    let text = String::from_utf8_lossy(&output.stdout);
    // `gh pr checks` exits with 8 while checks are pending, and still prints them.
    serde_json::from_str(&text).map_err(|_| {
        let error = String::from_utf8_lossy(&output.stderr);
        format!("gh failed: {}", error.trim())
    })
}

// ---- Conditions ----

/// What a condition was when the wait started, to compare with.
enum Watch {
    Port {
        host: String,
        port: u16,
        open: bool,
    },
    JobOutput {
        job: Arc<Job>,
        offset: usize,
        pattern: Regex,
    },
    FileOutput {
        path: PathBuf,
        offset: u64,
        pattern: Regex,
        partial: String,
    },
    File {
        path: PathBuf,
        change: FileWatch,
        before: Option<Fingerprint>,
    },
    Exit {
        job: Arc<Job>,
    },
    Http {
        url: String,
        status: Option<u16>,
        client: reqwest::Client,
    },
    Run {
        id: String,
        repo: Option<String>,
    },
    Checks {
        pr: String,
        repo: Option<String>,
    },
    Serial {
        port: Arc<crate::serial::Port>,
        offset: u64,
        pattern: Regex,
    },
    Mqtt {
        link: Arc<crate::mqtt::Link>,
        offset: u64,
        topic: Option<String>,
        pattern: Regex,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Fingerprint(Vec<(PathBuf, u64, Option<SystemTime>)>);

fn fingerprint(path: &Path) -> Option<Fingerprint> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return Some(Fingerprint(vec![(
            path.to_path_buf(),
            meta.len(),
            meta.modified().ok(),
        )]));
    }
    let mut entries = Vec::new();
    for entry in walk(path).into_iter().take(20_000) {
        if let Ok(meta) = std::fs::metadata(&entry) {
            entries.push((entry, meta.len(), meta.modified().ok()));
        }
    }
    entries.sort();
    Some(Fingerprint(entries))
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            out.push(path.clone());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            }
            if out.len() > 20_000 {
                return out;
            }
        }
    }
    out
}

fn regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|e| format!("The pattern is not a valid regular expression: {e}"))
}

fn known_job(pid: u32) -> Result<Arc<Job>, String> {
    job(pid).ok_or_else(|| {
        format!(
            "Process {pid} was not started by shell with background: true in this run of Henia."
        )
    })
}

/// A path for a condition: absolute, or under the project folder.
pub fn condition_path(root: &Path, path: &str) -> PathBuf {
    crate::tools::resolve(root, path).0
}

impl Watch {
    fn start(condition: &WaitCondition, root: &Path, session: &str) -> Result<Self, String> {
        Ok(match condition {
            WaitCondition::Port { port, host, open } => Watch::Port {
                host: if host.trim().is_empty() {
                    "127.0.0.1".into()
                } else {
                    host.trim().to_string()
                },
                port: *port,
                open: *open,
            },
            WaitCondition::Output {
                process_id,
                path,
                pattern,
            } => {
                let pattern = regex(pattern)?;
                match (process_id, path) {
                    (Some(pid), _) => {
                        let job = known_job(*pid)?;
                        Watch::JobOutput {
                            offset: job.total(),
                            job,
                            pattern,
                        }
                    }
                    (None, Some(path)) => {
                        let path = condition_path(root, path);
                        let offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                        Watch::FileOutput {
                            path,
                            offset,
                            pattern,
                            partial: String::new(),
                        }
                    }
                    (None, None) => {
                        return Err("An output condition needs a process_id or a path.".into())
                    }
                }
            }
            WaitCondition::File { path, change } => {
                let path = condition_path(root, path);
                Watch::File {
                    before: fingerprint(&path),
                    path,
                    change: *change,
                }
            }
            WaitCondition::ProcessExit { process_id } => Watch::Exit {
                job: known_job(*process_id)?,
            },
            WaitCondition::Http { url, status } => {
                let parsed = reqwest::Url::parse(url).map_err(|e| format!("Not a URL: {e}"))?;
                if !matches!(parsed.scheme(), "http" | "https") {
                    return Err("Only http and https addresses can be waited for.".into());
                }
                Watch::Http {
                    url: url.clone(),
                    status: *status,
                    client: reqwest::Client::builder()
                        .timeout(Duration::from_secs(10))
                        .build()
                        .map_err(|e| e.to_string())?,
                }
            }
            WaitCondition::GithubRun { run_id, repo } => Watch::Run {
                id: run_id.trim().to_string(),
                repo: repo.clone().filter(|r| !r.trim().is_empty()),
            },
            WaitCondition::PrChecks { pr, repo } => Watch::Checks {
                pr: pr.trim().to_string(),
                repo: repo.clone().filter(|r| !r.trim().is_empty()),
            },
            WaitCondition::Serial { port, pattern } => {
                let pattern = regex(pattern)?;
                let open = crate::serial::get(port.trim())
                    .filter(|p| session.is_empty() || p.owner.as_deref() == Some(session))
                    .ok_or_else(|| format!("{port} is not open in this session: open it with the serial tool first."))?;
                Watch::Serial {
                    offset: open.total(),
                    port: open,
                    pattern,
                }
            }
            WaitCondition::Mqtt { topic, pattern } => {
                let pattern = regex(pattern)?;
                let topic = topic
                    .clone()
                    .map(|t| t.trim().to_string())
                    .filter(|t| !t.is_empty());
                if let Some(topic) = &topic {
                    crate::mqtt::valid_filter(topic)?;
                }
                let link = crate::mqtt::get(session)
                    .ok_or("This session has no MQTT link: connect with the mqtt tool first.")?;
                Watch::Mqtt {
                    offset: link.total(),
                    link,
                    topic,
                    pattern,
                }
            }
        })
    }

    fn interval(&self) -> Duration {
        match self {
            Watch::Run { .. } | Watch::Checks { .. } => Duration::from_secs(15),
            Watch::Http { .. } => Duration::from_secs(1),
            Watch::File { .. } => Duration::from_millis(700),
            Watch::Serial { .. } | Watch::Mqtt { .. } => Duration::from_millis(100),
            _ => Duration::from_millis(250),
        }
    }

    /// `Ok(Some)` when the condition holds, with what to say about it; `Err` when it
    /// never can.
    async fn check(&mut self, root: &Path) -> Result<Option<(String, Option<String>)>, String> {
        match self {
            Watch::Port { host, port, open } => {
                let listening = tokio::time::timeout(
                    Duration::from_millis(500),
                    tokio::net::TcpStream::connect((host.as_str(), *port)),
                )
                .await
                .is_ok_and(|r| r.is_ok());
                Ok((listening == *open).then(|| {
                    let state = if *open { "open" } else { "closed" };
                    (format!("port {port} is {state}"), None)
                }))
            }
            Watch::JobOutput {
                job,
                offset,
                pattern,
            } => {
                let new = job.since(*offset);
                if let Some(line) = new.lines().find(|l| pattern.is_match(l)) {
                    return Ok(Some((
                        format!("process {} printed: {}", job.pid, line.trim()),
                        Some(job.tail()),
                    )));
                }
                if let Some(code) = job.exited() {
                    return Err(format!(
                        "Process {} exited{} without printing a matching line.\n{}",
                        job.pid,
                        code.map(|c| format!(" with code {c}")).unwrap_or_default(),
                        job.tail()
                    ));
                }
                Ok(None)
            }
            Watch::FileOutput {
                path,
                offset,
                pattern,
                partial,
            } => {
                let Ok(bytes) = std::fs::read(&*path) else {
                    return Ok(None);
                };
                let len = bytes.len() as u64;
                if len < *offset {
                    // Rotated or truncated: read it from the start.
                    *offset = 0;
                    partial.clear();
                }
                let new = String::from_utf8_lossy(&bytes[*offset as usize..]).into_owned();
                *offset = len;
                partial.push_str(&new);
                let matched = partial
                    .split('\n')
                    .find(|l| pattern.is_match(l.trim_end_matches('\r')))
                    .map(|l| l.trim().to_string());
                if let Some(at) = partial.rfind('\n') {
                    partial.drain(..=at);
                }
                Ok(matched.map(|line| (format!("{} has: {line}", path.display()), None)))
            }
            Watch::File {
                path,
                change,
                before,
            } => {
                let now = fingerprint(path);
                let held = match change {
                    FileWatch::Appears => now.is_some(),
                    FileWatch::Disappears => now.is_none(),
                    FileWatch::Changed => now != *before,
                };
                let what = match change {
                    FileWatch::Appears => "appeared",
                    FileWatch::Disappears => "is gone",
                    FileWatch::Changed => "changed",
                };
                Ok(held.then(|| (format!("{} {what}", path.display()), None)))
            }
            Watch::Exit { job } => Ok(job.exited().map(|code| {
                (
                    match code {
                        Some(code) => format!("process {} exited with code {code}", job.pid),
                        None => format!("process {} was killed", job.pid),
                    },
                    Some(job.tail()),
                )
            })),
            Watch::Http {
                url,
                status,
                client,
            } => {
                let Ok(response) = client.get(url.as_str()).send().await else {
                    return Ok(None);
                };
                let got = response.status().as_u16();
                let held = match status {
                    Some(want) => got == *want,
                    None => (200..300).contains(&got),
                };
                Ok(held.then(|| (format!("{url} answered {got}"), None)))
            }
            Watch::Run { id, repo } => {
                let mut args = vec![
                    "run".to_string(),
                    "view".into(),
                    id.clone(),
                    "--json".into(),
                    "status,conclusion,name,url".into(),
                ];
                if let Some(repo) = repo {
                    args.extend(["--repo".into(), repo.clone()]);
                }
                let run = gh_json(args, root).await?;
                if run["status"].as_str() != Some("completed") {
                    return Ok(None);
                }
                let conclusion = run["conclusion"].as_str().unwrap_or("unknown");
                Ok(Some((
                    format!("GitHub run {id} finished: {conclusion}"),
                    run["url"].as_str().map(str::to_string),
                )))
            }
            Watch::Serial {
                port,
                offset,
                pattern,
            } => {
                let new = port.since(*offset);
                *offset = port.total();
                if let Some(line) = new
                    .iter()
                    .find(|l| l.dir == henia_protocol::SerialDir::Rx && pattern.is_match(&l.text))
                {
                    return Ok(Some((
                        format!("{} printed: {}", port.name, line.text.trim()),
                        None,
                    )));
                }
                if crate::serial::get(&port.name).is_none_or(|p| !Arc::ptr_eq(&p, port)) {
                    return Err(format!("{} closed before a matching line came.", port.name));
                }
                Ok(None)
            }
            Watch::Mqtt {
                link,
                offset,
                topic,
                pattern,
            } => {
                let new = link.since(*offset);
                *offset = link.total();
                let found = new.iter().find(|m| {
                    !m.sent
                        && topic
                            .as_deref()
                            .is_none_or(|t| crate::mqtt::matches(t, &m.topic))
                        && pattern.is_match(&m.payload)
                });
                if let Some(m) = found {
                    return Ok(Some((format!("{}: {}", m.topic, m.payload.trim()), None)));
                }
                if crate::mqtt::get(&link.session_id).is_none_or(|l| !Arc::ptr_eq(&l, link)) {
                    return Err("The MQTT link closed before a matching message came.".into());
                }
                Ok(None)
            }
            Watch::Checks { pr, repo } => {
                let mut args = vec![
                    "pr".to_string(),
                    "checks".into(),
                    pr.clone(),
                    "--json".into(),
                    "name,bucket".into(),
                ];
                if let Some(repo) = repo {
                    args.extend(["--repo".into(), repo.clone()]);
                }
                let checks = gh_json(args, root).await?;
                let list = checks.as_array().cloned().unwrap_or_default();
                if list.is_empty() || list.iter().any(|c| c["bucket"] == "pending") {
                    return Ok(None);
                }
                let count = |bucket: &str| list.iter().filter(|c| c["bucket"] == bucket).count();
                let failed: Vec<&str> = list
                    .iter()
                    .filter(|c| c["bucket"] == "fail")
                    .filter_map(|c| c["name"].as_str())
                    .collect();
                let mut text = format!(
                    "checks of {pr} finished: {} passed, {} failed, {} skipped",
                    count("pass"),
                    count("fail"),
                    count("skipping") + count("cancel")
                );
                if !failed.is_empty() {
                    text.push_str(&format!(" (failed: {})", failed.join(", ")));
                }
                Ok(Some((text, None)))
            }
        }
    }
}

fn seconds(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    if secs < 60 {
        format!("{secs} s")
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

/// Waits until the conditions hold (all, or the first), the timeout passes or `cancel`
/// fires. Needs no model and spends no tokens.
pub async fn wait(
    conditions: &[WaitCondition],
    all: bool,
    timeout: Duration,
    cancel: &CancellationToken,
    root: &Path,
) -> Outcome {
    wait_in(conditions, all, timeout, cancel, root, "").await
}

/// `wait` for a session: serial and MQTT conditions read what that session has open.
pub async fn wait_in(
    conditions: &[WaitCondition],
    all: bool,
    timeout: Duration,
    cancel: &CancellationToken,
    root: &Path,
    session: &str,
) -> Outcome {
    let started = Instant::now();
    let failed = |summary: String| Outcome {
        state: WaitState::Failed,
        summary,
        detail: None,
    };
    if conditions.is_empty() {
        return failed("Give at least one condition.".into());
    }
    let mut watches = Vec::new();
    for condition in conditions {
        match Watch::start(condition, root, session) {
            Ok(watch) => watches.push((watch, Instant::now(), None::<(String, Option<String>)>)),
            Err(error) => return failed(error),
        }
    }
    let deadline = started + timeout;
    loop {
        for (watch, next, met) in watches.iter_mut() {
            if met.is_some() || Instant::now() < *next {
                continue;
            }
            // A check that does not answer (a hung `gh`, a silent server) ends with the
            // timeout and the stop button like the pauses between checks do.
            let checked = tokio::select! {
                checked = watch.check(root) => checked,
                _ = cancel.cancelled() => {
                    return Outcome {
                        state: WaitState::Cancelled,
                        summary: format!("cancelled by the user after {}", seconds(started.elapsed())),
                        detail: None,
                    };
                }
                _ = tokio::time::sleep_until(deadline.into()) => {
                    return Outcome {
                        state: WaitState::TimedOut,
                        summary: format!("timed out after {}", seconds(timeout)),
                        detail: None,
                    };
                }
            };
            match checked {
                Ok(found) => *met = found,
                Err(error) => {
                    return Outcome {
                        state: WaitState::Failed,
                        summary: error,
                        detail: None,
                    }
                }
            }
            *next = Instant::now() + watch.interval();
        }
        let done = if all {
            watches.iter().all(|(_, _, m)| m.is_some())
        } else {
            watches.iter().any(|(_, _, m)| m.is_some())
        };
        if done {
            let found: Vec<(String, Option<String>)> =
                watches.into_iter().filter_map(|(_, _, m)| m).collect();
            let summary = found
                .iter()
                .map(|(s, _)| s.as_str())
                .collect::<Vec<_>>()
                .join("; ");
            let detail = found
                .into_iter()
                .filter_map(|(_, d)| d)
                .collect::<Vec<_>>()
                .join("\n");
            return Outcome {
                state: WaitState::Met,
                summary: format!("{summary} (after {})", seconds(started.elapsed())),
                detail: (!detail.trim().is_empty()).then_some(detail),
            };
        }
        let pause = Duration::from_millis(200);
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = cancel.cancelled() => {
                return Outcome {
                    state: WaitState::Cancelled,
                    summary: format!("cancelled by the user after {}", seconds(started.elapsed())),
                    detail: None,
                };
            }
        }
        if Instant::now() >= deadline {
            return Outcome {
                state: WaitState::TimedOut,
                summary: format!("timed out after {}", seconds(timeout)),
                detail: None,
            };
        }
    }
}

/// The text the model gets for an outcome.
pub fn result_text(outcome: &Outcome) -> String {
    let lead = match outcome.state {
        WaitState::Met => "Done",
        WaitState::TimedOut => "Not met",
        WaitState::Cancelled => "Stopped",
        WaitState::Failed => "Cannot wait",
        WaitState::Waiting => "Waiting",
    };
    let mut text = format!("{lead}: {}.", outcome.summary.trim_end_matches('.'));
    if let Some(detail) = &outcome.detail {
        text.push_str(&format!("\n\nEnd of the output:\n{detail}"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quick() -> Duration {
        Duration::from_secs(5)
    }

    /// A server that takes the connection and never answers.
    async fn silent_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
            }
        });
        (url, task)
    }

    fn http(url: &str) -> Vec<WaitCondition> {
        vec![WaitCondition::Http {
            url: url.into(),
            status: None,
        }]
    }

    #[tokio::test]
    async fn the_timeout_also_ends_a_check_that_does_not_answer() {
        let (url, server) = silent_server().await;
        let started = Instant::now();
        let outcome = wait(
            &http(&url),
            false,
            Duration::from_secs(1),
            &CancellationToken::new(),
            Path::new("."),
        )
        .await;
        server.abort();
        assert_eq!(outcome.state, WaitState::TimedOut);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
    }

    #[tokio::test]
    async fn stopping_also_ends_a_check_that_does_not_answer() {
        let (url, server) = silent_server().await;
        let cancel = CancellationToken::new();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            stopper.cancel();
        });
        let started = Instant::now();
        let outcome = wait(
            &http(&url),
            false,
            Duration::from_secs(60),
            &cancel,
            Path::new("."),
        )
        .await;
        server.abort();
        assert_eq!(outcome.state, WaitState::Cancelled);
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_reused_process_id_finds_the_newest_job() {
        let make = |exit: Option<Option<i32>>| {
            Arc::new(Job {
                pid: 4_000_001,
                session_id: "s".into(),
                output: Mutex::default(),
                exit: Mutex::new(exit),
            })
        };
        // The system handed the id of a finished command to a new one.
        let (old, new) = (make(Some(Some(1))), make(None));
        lock(jobs()).extend([old, new.clone()]);
        let found = job(4_000_001).expect("a job");
        lock(jobs()).retain(|j| j.pid != 4_000_001);
        assert!(
            Arc::ptr_eq(&found, &new),
            "the finished job of the old process was returned"
        );
    }

    async fn run(conditions: Vec<WaitCondition>, all: bool, timeout: Duration) -> Outcome {
        let dir = std::env::temp_dir();
        wait(&conditions, all, timeout, &CancellationToken::new(), &dir).await
    }

    #[tokio::test]
    async fn a_port_opens_and_closes() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let open = WaitCondition::Port {
            port,
            host: "127.0.0.1".into(),
            open: true,
        };
        let outcome = run(vec![open], false, quick()).await;
        assert_eq!(outcome.state, WaitState::Met, "{outcome:?}");
        assert!(outcome.summary.contains(&format!("port {port} is open")));
        let closed = WaitCondition::Port {
            port,
            host: "127.0.0.1".into(),
            open: false,
        };
        let waiting = tokio::spawn(async move { run(vec![closed], false, quick()).await });
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(listener);
        assert_eq!(waiting.await.unwrap().state, WaitState::Met);
    }

    #[tokio::test]
    async fn times_out_and_cancels() {
        // A port nothing listens on: bound and dropped at once.
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let condition = WaitCondition::Port {
            port,
            host: "127.0.0.1".into(),
            open: true,
        };
        let outcome = run(vec![condition.clone()], false, Duration::from_millis(600)).await;
        assert_eq!(outcome.state, WaitState::TimedOut);
        let token = register("w-cancel");
        let waiting = {
            let token = token.clone();
            tokio::spawn(async move {
                wait(&[condition], false, quick(), &token, &std::env::temp_dir()).await
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel("w-cancel").unwrap();
        assert_eq!(waiting.await.unwrap().state, WaitState::Cancelled);
        assert!(cancel("w-cancel").is_err());
    }

    #[tokio::test]
    async fn a_file_appears_changes_and_disappears() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("out.txt");
        let at = |change| WaitCondition::File {
            path: file.display().to_string(),
            change,
        };
        let root = dir.path().to_path_buf();
        let appear = tokio::spawn({
            let c = at(FileWatch::Appears);
            let root = root.clone();
            async move { wait(&[c], false, quick(), &CancellationToken::new(), &root).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(&file, "one").unwrap();
        assert_eq!(appear.await.unwrap().state, WaitState::Met);
        let change = tokio::spawn({
            let c = at(FileWatch::Changed);
            let root = root.clone();
            async move { wait(&[c], false, quick(), &CancellationToken::new(), &root).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::write(&file, "one and two").unwrap();
        assert_eq!(change.await.unwrap().state, WaitState::Met);
        let gone = tokio::spawn({
            let c = at(FileWatch::Disappears);
            async move { wait(&[c], false, quick(), &CancellationToken::new(), &root).await }
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::remove_file(&file).unwrap();
        assert_eq!(gone.await.unwrap().state, WaitState::Met);
    }

    #[tokio::test]
    async fn a_new_line_in_a_log_file() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("build.log");
        std::fs::write(&log, "old: ready\n").unwrap();
        let condition = WaitCondition::Output {
            process_id: None,
            path: Some("build.log".into()),
            pattern: "ready in \\d+ ms".into(),
        };
        let root = dir.path().to_path_buf();
        let waiting = tokio::spawn(async move {
            wait(
                &[condition],
                false,
                quick(),
                &CancellationToken::new(),
                &root,
            )
            .await
        });
        tokio::time::sleep(Duration::from_millis(400)).await;
        std::fs::write(&log, "old: ready\nbuilding\nready in 42 ms\n").unwrap();
        let outcome = waiting.await.unwrap();
        assert_eq!(outcome.state, WaitState::Met, "{outcome:?}");
        assert!(outcome.summary.contains("ready in 42 ms"));
    }

    #[tokio::test]
    async fn a_background_process_prints_and_exits() {
        let dir = tempfile::tempdir().unwrap();
        let script = if cfg!(windows) {
            "Write-Output 'starting'; Start-Sleep -Milliseconds 600; Write-Output 'server ready'; Start-Sleep -Milliseconds 600; exit 3"
        } else {
            "echo starting; sleep 0.6; echo 'server ready'; sleep 0.6; exit 3"
        };
        let mut command = crate::tools::shell_command(script);
        command
            .current_dir(dir.path())
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let pid = start_job(command, "s").unwrap();
        let slow = Duration::from_secs(60);
        let printed = WaitCondition::Output {
            process_id: Some(pid),
            path: None,
            pattern: "server ready".into(),
        };
        let outcome = run(vec![printed], false, slow).await;
        assert_eq!(outcome.state, WaitState::Met, "{outcome:?}");
        let exit = WaitCondition::ProcessExit { process_id: pid };
        let outcome = run(vec![exit], false, slow).await;
        assert_eq!(outcome.state, WaitState::Met, "{outcome:?}");
        assert!(
            outcome.summary.contains("exited with code 3"),
            "{outcome:?}"
        );
        assert!(outcome.detail.unwrap().contains("server ready"));
        let unknown = WaitCondition::ProcessExit { process_id: 1 };
        assert_eq!(
            run(vec![unknown], false, slow).await.state,
            WaitState::Failed
        );
    }

    #[tokio::test]
    async fn an_http_status_and_all_conditions() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = socket.read(&mut buf).await;
                let _ = socket
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
            }
        });
        let url = format!("http://127.0.0.1:{port}/health");
        let ok = WaitCondition::Http {
            url: url.clone(),
            status: None,
        };
        let port_open = WaitCondition::Port {
            port,
            host: "127.0.0.1".into(),
            open: true,
        };
        let outcome = run(vec![ok, port_open], true, quick()).await;
        assert_eq!(outcome.state, WaitState::Met, "{outcome:?}");
        assert!(outcome.summary.contains("answered 204"));
        let other = WaitCondition::Http {
            url,
            status: Some(200),
        };
        assert_eq!(
            run(vec![other], false, Duration::from_millis(1500))
                .await
                .state,
            WaitState::TimedOut
        );
    }

    #[tokio::test]
    async fn github_runs_and_checks_through_gh() {
        let calls = Arc::new(Mutex::new(0u32));
        let counter = calls.clone();
        set_gh_for_tests(Some(Box::new(move |args: &[String]| {
            let mut n = lock(&counter);
            *n += 1;
            if args[0] == "run" {
                return Ok(
                    json!({ "status": "completed", "conclusion": "success", "url": "https://github.com/o/r/actions/runs/7" }),
                );
            }
            Ok(json!([
                { "name": "build", "bucket": "pass" },
                { "name": "lint", "bucket": "fail" }
            ]))
        })));
        let run_done = WaitCondition::GithubRun {
            run_id: "7".into(),
            repo: Some("o/r".into()),
        };
        let outcome = run(vec![run_done], false, quick()).await;
        assert!(outcome.summary.contains("finished: success"), "{outcome:?}");
        let checks = WaitCondition::PrChecks {
            pr: "12".into(),
            repo: None,
        };
        let outcome = run(vec![checks], false, quick()).await;
        assert!(
            outcome.summary.contains("1 passed, 1 failed") && outcome.summary.contains("lint"),
            "{outcome:?}"
        );
        set_gh_for_tests(None);
    }

    #[test]
    fn job_output_keeps_its_end_and_offsets() {
        let job = Job {
            pid: 1,
            session_id: "s".into(),
            output: Mutex::default(),
            exit: Mutex::new(None),
        };
        job.push("hello ");
        let offset = job.total();
        job.push("world\n");
        assert_eq!(job.since(offset), "world\n");
        let big = "x".repeat(JOB_OUTPUT_BYTES);
        job.push(&big);
        assert!(lock(&job.output).text.len() <= JOB_OUTPUT_BYTES);
        assert_eq!(job.since(offset).len(), JOB_OUTPUT_BYTES);
    }
}
