//! An agent's own sign-in, run in the background so nobody needs a terminal. Henia starts
//! the CLI's login (or ACP's `authenticate`), reads what it prints and shows the user the
//! page to open, a one-time code to type there, or a field for the code the page shows,
//! which goes to the CLI's input. The CLI keeps the credentials; Henia never sees them.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use henia_protocol::{AgentSignIn, AgentSignInState, Command, Event, ProcessKind, ResponseData};
use regex::Regex;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::agents::{Launch, SignInHow};
use crate::app::Shared;
use crate::lock;

/// A sign-in nobody finishes stops after this long.
const GIVE_UP: Duration = Duration::from_secs(15 * 60);
/// An agent that has not answered `initialize` by then is stuck, often on its own sign-in.
const START_TIMEOUT: Duration = Duration::from_secs(60);
/// Lines of the CLI's output kept for the user.
const OUTPUT_LINES: usize = 12;

/// The sign-ins running or ended, one per agent.
#[derive(Default)]
pub(crate) struct SignIns {
    runs: Mutex<HashMap<String, Run>>,
}

struct Run {
    state: AgentSignIn,
    input: mpsc::UnboundedSender<String>,
    cancel: CancellationToken,
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    match command {
        Command::StartAgentSignIn { agent_id } => Ok(ResponseData::AgentSignIn {
            sign_in: start(shared, &agent_id).await?,
        }),
        Command::SendAgentSignInCode { agent_id, code } => {
            let code = code.trim().to_string();
            if code.is_empty() || code.contains(['\n', '\r']) {
                return Err("Paste the code the sign-in page shows.".into());
            }
            let runs = lock(&shared.sign_ins.runs);
            let run = runs
                .get(&agent_id)
                .filter(|r| r.state.state == AgentSignInState::Running)
                .ok_or("This sign-in is no longer running. Start it again.")?;
            run.input
                .send(code)
                .map_err(|_| "This sign-in is no longer running. Start it again.".to_string())?;
            Ok(ResponseData::Ok)
        }
        Command::CancelAgentSignIn { agent_id } => {
            if let Some(run) = lock(&shared.sign_ins.runs).get(&agent_id) {
                run.cancel.cancel();
            }
            Ok(ResponseData::Ok)
        }
        _ => Err("Not a sign-in command.".into()),
    }
}

async fn start(shared: &Arc<Shared>, agent_id: &str) -> Result<AgentSignIn, String> {
    let custom = shared.custom_agents()?;
    let (launch, how) = shared
        .agents
        .sign_in(agent_id, &custom)
        .ok_or("Henia cannot sign in to this agent by itself. Open its sign-in in a terminal.")?;
    // ACP's `authenticate` replaces the stored sign-in even when it then fails, as Gemini
    // CLI does now that Google refuses new sign-ins: a working one is never put at risk.
    if matches!(how, SignInHow::Acp(_)) && shared.agents.signed_in(agent_id).await == Some(true) {
        return Err(format!(
            "{} is already signed in. To use another account, sign out in its own CLI first.",
            launch.name
        ));
    }
    let mut runs = lock(&shared.sign_ins.runs);
    if let Some(run) = runs.get(agent_id) {
        if run.state.state == AgentSignInState::Running {
            return Ok(run.state.clone());
        }
    }
    let state = AgentSignIn {
        agent_id: agent_id.to_string(),
        agent_name: launch.name.clone(),
        state: AgentSignInState::Running,
        url: None,
        code: None,
        asks_for_code: false,
        message: None,
        output: Vec::new(),
    };
    let (input, codes) = mpsc::unbounded_channel();
    let cancel = CancellationToken::new();
    runs.insert(
        agent_id.to_string(),
        Run {
            state: state.clone(),
            input,
            cancel: cancel.clone(),
        },
    );
    drop(runs);
    let shared = shared.clone();
    let id = agent_id.to_string();
    tokio::spawn(async move {
        let progress = Progress {
            shared: shared.clone(),
            id: id.clone(),
            reader: Reader::default(),
        };
        let ended = tokio::select! {
            ended = drive(&launch, how, &progress, codes, &cancel) => ended,
            _ = tokio::time::sleep(GIVE_UP) => {
                cancel.cancel();
                Err("The sign-in was not finished in 15 minutes. Start it again.".into())
            }
        };
        let ended =
            if cancel.is_cancelled() && ended.is_ok() {
                End::Cancelled
            } else {
                match ended {
                    Ok(()) => match shared.agents.signed_in(&id).await {
                        Some(false) => End::Failed(progress.last_words().unwrap_or_else(|| {
                            format!("{} still reports no account.", launch.name)
                        })),
                        _ => End::Done,
                    },
                    Err(_) if cancel.is_cancelled() => End::Cancelled,
                    Err(message) => End::Failed(message),
                }
            };
        progress.update(|s| match ended {
            End::Done => s.state = AgentSignInState::Done,
            End::Cancelled => s.state = AgentSignInState::Cancelled,
            End::Failed(message) => {
                s.state = AgentSignInState::Failed;
                s.message = Some(message);
            }
        });
    });
    Ok(state)
}

enum End {
    Done,
    Cancelled,
    Failed(String),
}

/// Runs the sign-in until the CLI ends it. `Ok` when it ended without an error of its own.
async fn drive(
    launch: &Launch,
    how: SignInHow,
    progress: &Progress,
    codes: mpsc::UnboundedReceiver<String>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    match how {
        SignInHow::Run(_) => run_cli(launch, progress, codes, cancel).await,
        SignInHow::Acp(method) => run_acp(launch, method, progress, cancel).await,
        SignInHow::Terminal => Err("This agent signs in only in a terminal.".into()),
    }
}

/// The CLI's own login command: its output on both streams, pasted codes to its input.
async fn run_cli(
    launch: &Launch,
    progress: &Progress,
    mut codes: mpsc::UnboundedReceiver<String>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let mut command = tokio::process::Command::new(&launch.program);
    crate::process::hide_window(&mut command);
    command
        .args(&launch.args)
        .current_dir(dirs::home_dir().unwrap_or_else(std::env::temp_dir))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = crate::process::spawn(
        &mut command,
        ProcessKind::Agent,
        &format!("{} sign-in", launch.name),
    )
    .map_err(|e| format!("Cannot start {}: {e}", launch.name))?;
    let pid = child.id();
    let (Some(mut stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(format!("Cannot read {}.", launch.name));
    };
    let (chunks, mut printed) = mpsc::unbounded_channel();
    read_chunks(stdout, chunks.clone());
    read_chunks(stderr, chunks);
    let status = loop {
        tokio::select! {
            Some(text) = printed.recv() => progress.read(&text),
            Some(code) = codes.recv() => {
                progress.update(|s| s.asks_for_code = false);
                let line = format!("{code}\n");
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    return Err(format!("{} stopped reading the code.", launch.name));
                }
            }
            status = child.wait() => break status,
            _ = cancel.cancelled() => {
                if let Some(pid) = pid {
                    crate::tools::kill_tree(pid).await;
                }
                let _ = child.kill().await;
                return Ok(());
            }
        }
    };
    // What it printed last, after it ended.
    while let Ok(text) = printed.try_recv() {
        progress.read(&text);
    }
    let status = status.map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(progress
            .last_words()
            .unwrap_or_else(|| format!("{} could not sign in.", launch.name)))
    }
}

fn read_chunks(
    mut stream: impl AsyncRead + Unpin + Send + 'static,
    out: mpsc::UnboundedSender<String>,
) {
    tokio::spawn(async move {
        let mut buffer = [0u8; 4096];
        while let Ok(read) = stream.read(&mut buffer).await {
            if read == 0
                || out
                    .send(String::from_utf8_lossy(&buffer[..read]).into_owned())
                    .is_err()
            {
                break;
            }
        }
    });
}

/// ACP's `authenticate` (`auth/login` in version 2): the agent opens the sign-in page itself and says where on stderr.
async fn run_acp(
    launch: &Launch,
    method: Option<&str>,
    progress: &Progress,
    cancel: &CancellationToken,
) -> Result<(), String> {
    let (lines, mut stderr) = mpsc::unbounded_channel();
    let home = dirs::home_dir().unwrap_or_else(std::env::temp_dir);
    let (conn, _incoming) =
        crate::acp::Connection::spawn_watched(launch, &home, ProcessKind::Agent, Some(lines))?;
    let result = async {
        let capabilities = json!({
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false
        });
        let init = crate::acp_v2::initialize(&conn, &capabilities, crate::acp_v2::newest_first());
        let (version, init) =
            match tokio::time::timeout(START_TIMEOUT, watch(init, &mut stderr, progress, cancel))
                .await
            {
                Ok(Some(Ok(init))) => init,
                Ok(Some(Err(e))) => {
                    return Err(format!("{} did not start: {}", launch.name, e.message))
                }
                Ok(None) => return Ok(()),
                Err(_) => {
                    return Err(progress.last_words().map_or_else(
                        || format!("{} did not start in time.", launch.name),
                        |words| format!("{} did not start in time: {words}", launch.name),
                    ))
                }
            };
        let method_id = pick_method(&init["authMethods"], method).ok_or_else(|| {
            format!(
                "{} offers no sign-in through the browser. Open its sign-in in a terminal.",
                launch.name
            )
        })?;
        let login = if version >= 2 {
            "auth/login"
        } else {
            "authenticate"
        };
        let authenticate = conn.request(login, json!({ "methodId": method_id }));
        match watch(authenticate, &mut stderr, progress, cancel).await {
            Some(result) => result.map(|_| ()).map_err(|e| e.message),
            None => Ok(()),
        }
    }
    .await;
    conn.shutdown().await;
    result
}

/// Waits for an answer of the agent while showing what it writes to stderr. `None` when
/// the sign-in was cancelled.
async fn watch<T>(
    answer: impl std::future::Future<Output = T>,
    stderr: &mut mpsc::UnboundedReceiver<String>,
    progress: &Progress,
    cancel: &CancellationToken,
) -> Option<T> {
    tokio::pin!(answer);
    loop {
        tokio::select! {
            Some(line) = stderr.recv() => progress.read(&format!("{line}\n")),
            result = &mut answer => {
                while let Ok(line) = stderr.try_recv() {
                    progress.read(&format!("{line}\n"));
                }
                return Some(result);
            }
            _ = cancel.cancelled() => return None,
        }
    }
}

/// The sign-in to ask for: the one named, else the first that is not an API key, a
/// gateway or a terminal command.
fn pick_method(methods: &Value, wanted: Option<&str>) -> Option<String> {
    let methods = methods.as_array()?;
    // `methodId` in version 2 of the protocol.
    let id = |m: &Value| {
        let id = m["methodId"].as_str().or_else(|| m["id"].as_str());
        id.map(str::to_string)
    };
    // One that runs in a terminal is never asked for over the protocol.
    let mut methods = methods.iter().filter(|m| m["type"] != "terminal");
    if let Some(wanted) = wanted {
        if let Some(found) = methods.clone().find(|m| id(m).as_deref() == Some(wanted)) {
            return id(found);
        }
    }
    methods
        .find(|m| {
            let name = id(m).unwrap_or_default().to_lowercase();
            let meta = &m["_meta"];
            !name.contains("key")
                && !name.contains("vertex")
                && !name.contains("gateway")
                && meta["api-key"].is_null()
                && meta["gateway"].is_null()
                && meta["terminal-auth"].is_null()
        })
        .and_then(id)
}

/// Turns what the CLI prints into the sign-in's state and sends it to the clients.
struct Progress {
    shared: Arc<Shared>,
    id: String,
    reader: Reader,
}

impl Progress {
    fn update(&self, change: impl FnOnce(&mut AgentSignIn)) {
        let state = {
            let mut runs = lock(&self.shared.sign_ins.runs);
            let Some(run) = runs.get_mut(&self.id) else {
                return;
            };
            change(&mut run.state);
            run.state.clone()
        };
        let _ = self
            .shared
            .events
            .send((String::new(), Event::AgentSignInUpdated { sign_in: state }));
    }

    fn read(&self, text: &str) {
        let seen = self.reader.read(text);
        self.update(|s| {
            if seen.url.is_some() {
                s.url = seen.url;
            }
            if seen.code.is_some() {
                s.code = seen.code;
            }
            if seen.asks_for_code {
                s.asks_for_code = true;
            }
            s.output = seen.output;
        });
    }

    /// The CLI's last line, which says why it ended, without a prompt printed before it.
    fn last_words(&self) -> Option<String> {
        let lines = lock(&self.reader.lines);
        let line = lines.last()?;
        let words = match line.rsplit_once("> ") {
            Some((_, after)) if !after.trim().is_empty() => after.trim(),
            _ => line.as_str(),
        };
        Some(words.to_string())
    }
}

/// What the output showed so far.
struct Seen {
    url: Option<String>,
    code: Option<String>,
    asks_for_code: bool,
    output: Vec<String>,
}

/// Reads output that arrives in pieces: lines end with `\n` or `\r`, and a prompt such as
/// "Paste code here >" has no line end at all.
#[derive(Default)]
struct Reader {
    partial: Mutex<String>,
    lines: Mutex<Vec<String>>,
}

impl Reader {
    fn read(&self, text: &str) -> Seen {
        let mut partial = lock(&self.partial);
        partial.push_str(text);
        let mut complete = Vec::new();
        while let Some(end) = partial.find(['\n', '\r']) {
            let line: String = partial.drain(..=end).collect();
            complete.push(plain(&line));
        }
        let pending = plain(&partial);
        let mut lines = lock(&self.lines);
        for line in complete.iter().filter(|l| !l.is_empty()) {
            lines.push(line.clone());
        }
        let excess = lines.len().saturating_sub(OUTPUT_LINES);
        lines.drain(..excess);
        let fresh: Vec<&String> = complete.iter().chain([&pending]).collect();
        let mut seen = Seen {
            url: None,
            code: None,
            asks_for_code: false,
            output: lines.clone(),
        };
        if !pending.is_empty() {
            seen.output.push(pending.clone());
        }
        for line in fresh {
            if let Some(url) = url_in(line) {
                seen.url = Some(url);
            }
            let without_links = urls().replace_all(line, "");
            if let Some(code) = device_code().find(&without_links) {
                seen.code = Some(code.as_str().to_string());
            }
            let lower = line.to_lowercase();
            if (lower.contains("paste")
                || lower.contains("enter the")
                || lower.contains("authorization code"))
                && lower.contains("code")
                && !lower.contains("one-time code")
            {
                seen.asks_for_code = true;
            }
        }
        seen
    }
}

fn urls() -> &'static Regex {
    static URLS: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    URLS.get_or_init(|| Regex::new(r#"https://[^\s"'<>`]+"#).expect("valid"))
}

fn device_code() -> &'static Regex {
    static CODE: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    CODE.get_or_init(|| Regex::new(r"\b[A-Z0-9]{4}-[A-Z0-9]{4,5}\b").expect("valid"))
}

/// The sign-in page in a line, leaving out links to the agent's own documentation.
fn url_in(line: &str) -> Option<String> {
    let found = urls().find(line)?.as_str();
    let url = found.trim_end_matches(['.', ',', ')', ']']);
    let is_page = [
        "auth", "login", "oauth", "device", "signin", "sign-in", "code",
    ]
    .iter()
    .any(|w| url.to_lowercase().contains(w));
    is_page.then(|| url.to_string())
}

/// A line without terminal colors, cursor moves and window titles.
fn plain(text: &str) -> String {
    static ESCAPES: std::sync::OnceLock<Regex> = std::sync::OnceLock::new();
    let escapes = ESCAPES.get_or_init(|| {
        Regex::new(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b[@-Z\\-_]")
            .expect("valid")
    });
    escapes
        .replace_all(text, "")
        .chars()
        .filter(|c| !c.is_control() || *c == '\t')
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_page_and_a_prompt_from_claude() {
        let reader = Reader::default();
        let seen = reader.read("Opening browser to sign in\u{2026}\nIf the browser didn't open, visit: https://claude.com/cai/oauth/authorize?code=true&state=x\n");
        assert_eq!(
            seen.url.as_deref(),
            Some("https://claude.com/cai/oauth/authorize?code=true&state=x")
        );
        assert!(!seen.asks_for_code);
        let seen = reader.read("Paste code here if prompted > ");
        assert!(seen.asks_for_code);
        assert_eq!(seen.output.last().unwrap(), "Paste code here if prompted >");
    }

    #[test]
    fn reads_a_device_code_from_colored_codex_output() {
        let reader = Reader::default();
        let seen = reader.read(
            "1. Open this link in your browser\r\n   \x1b[94mhttps://auth.openai.com/codex/device\x1b[0m\r\n\r\n2. Enter this one-time code \x1b[90m(expires in 15 minutes)\x1b[0m\r\n   \x1b[94mAB12-CD34E\x1b[0m\r\n",
        );
        assert_eq!(
            seen.url.as_deref(),
            Some("https://auth.openai.com/codex/device")
        );
        assert_eq!(seen.code.as_deref(), Some("AB12-CD34E"));
        assert!(
            !seen.asks_for_code,
            "the code is typed on the page, not pasted back"
        );
        assert!(seen.output.iter().all(|l| !l.contains('\x1b')));
    }

    #[test]
    fn leaves_out_documentation_links() {
        assert_eq!(url_in("See https://docs.example.com/guide for more"), None);
        assert_eq!(
            url_in("navigate to https://accounts.google.com/o/oauth2/v2/auth?x=1."),
            Some("https://accounts.google.com/o/oauth2/v2/auth?x=1".into())
        );
    }

    #[test]
    fn picks_a_browser_sign_in_over_keys() {
        let methods = json!([
            { "id": "gemini-api-key", "_meta": { "api-key": {} } },
            { "id": "gateway", "_meta": { "gateway": {} } },
            { "id": "oauth-personal" }
        ]);
        assert_eq!(
            pick_method(&methods, None).as_deref(),
            Some("oauth-personal")
        );
        assert_eq!(
            pick_method(&methods, Some("gemini-api-key")).as_deref(),
            Some("gemini-api-key")
        );
        assert_eq!(
            pick_method(
                &json!([{ "id": "login", "_meta": { "terminal-auth": {} } }]),
                None
            ),
            None
        );
        let second = json!([
            { "methodId": "in-terminal", "type": "terminal" },
            { "methodId": "browser", "type": "agent" }
        ]);
        assert_eq!(pick_method(&second, None).as_deref(), Some("browser"));
    }
}
