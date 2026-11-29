//! Running the platform tools (`adb`, `xcrun simctl`, `powershell`...) and the helpers that
//! stay running: always with a time limit, never through a shell, the agent's text only as
//! arguments or data.

use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// Keeps a console window from opening for a child. No effect outside Windows.
pub fn hide_window(command: &mut Command) {
    #[cfg(windows)]
    command.creation_flags(0x0800_0000);
    #[cfg(not(windows))]
    let _ = command;
}

/// Stops a process and everything it started.
pub async fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let mut command = {
        let mut c = Command::new("taskkill");
        c.args(["/PID", &pid.to_string(), "/T", "/F"]);
        c
    };
    #[cfg(not(windows))]
    let mut command = {
        let mut c = Command::new("kill");
        c.args(["-TERM", &format!("-{pid}")]);
        c
    };
    hide_window(&mut command);
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// What a short command printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// The text when the command succeeded, else what it said went wrong.
    pub fn ok_text(&self, what: &str) -> Result<String, String> {
        if self.ok {
            Ok(self.text())
        } else {
            let said = if self.stderr.trim().is_empty() {
                self.text()
            } else {
                self.stderr.clone()
            };
            Err(format!("{what} failed: {}", said.trim()))
        }
    }
}

/// Runs a program to its end, at most `limit`.
pub async fn run(program: &str, args: &[&str], limit: Duration) -> Result<Output, String> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(command, program, limit).await
}

pub async fn run_command(
    mut command: Command,
    program: &str,
    limit: Duration,
) -> Result<Output, String> {
    hide_window(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let child = command
        .spawn()
        .map_err(|e| format!("Cannot run {program}: {e}"))?;
    match tokio::time::timeout(limit, child.wait_with_output()).await {
        Ok(Ok(out)) => Ok(Output {
            ok: out.status.success(),
            code: out.status.code(),
            stdout: out.stdout,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        }),
        Ok(Err(e)) => Err(format!("{program} failed: {e}")),
        Err(_) => Err(format!(
            "{program} did not answer within {} s.",
            limit.as_secs()
        )),
    }
}

/// Whether a program can be found on PATH.
pub fn on_path(program: &str) -> Option<std::path::PathBuf> {
    let exts: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(|s| s.to_ascii_lowercase())
            .collect()
    } else {
        vec![String::new()]
    };
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        for ext in &exts {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// A helper program that stays running and answers one JSON line per JSON line.
pub struct LineHelper {
    label: String,
    inner: tokio::sync::Mutex<Option<Running>>,
}

struct Running {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    stderr: Arc<std::sync::Mutex<String>>,
}

/// Builds the command that starts a helper, each time it (re)starts.
pub type Starter = Box<dyn Fn() -> Result<(Command, Duration), String> + Send + Sync>;

impl LineHelper {
    pub fn new(label: &str) -> Self {
        Self {
            label: label.into(),
            inner: tokio::sync::Mutex::new(None),
        }
    }

    /// Sends one command and reads its answer, starting the helper first if needed. An
    /// answer with an `error` field is an error.
    pub async fn call(
        &self,
        host: &dyn crate::driver::Host,
        start: &Starter,
        command: &Value,
        limit: Duration,
    ) -> Result<Value, String> {
        let mut guard = self.inner.lock().await;
        let alive = match guard.as_mut() {
            Some(r) => matches!(r.child.try_wait(), Ok(None)),
            None => false,
        };
        if !alive {
            if let Some(mut old) = guard.take() {
                let _ = old.child.kill().await;
            }
            let (mut cmd, first) = start()?;
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            let mut child = host
                .spawn(&mut cmd, &self.label)
                .map_err(|e| format!("Cannot start the {} helper: {e}", self.label))?;
            let stdin = child.stdin.take().ok_or("The helper has no input.")?;
            let stdout = BufReader::new(child.stdout.take().ok_or("The helper has no output.")?);
            let stderr = Arc::new(std::sync::Mutex::new(String::new()));
            if let Some(mut err) = child.stderr.take() {
                let tail = stderr.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    while let Ok(n) = err.read(&mut buf).await {
                        if n == 0 {
                            break;
                        }
                        let mut t = tail.lock().unwrap_or_else(|p| p.into_inner());
                        t.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if t.len() > 8000 {
                            let cut = t.len() - 4000;
                            let cut = (cut..t.len()).find(|&i| t.is_char_boundary(i)).unwrap_or(0);
                            *t = t[cut..].to_string();
                        }
                    }
                });
            }
            let mut running = Running {
                child,
                stdin,
                stdout,
                stderr,
            };
            // The first answer may take the helper's start (a compile) too.
            let hello = Self::exchange(
                &mut running,
                &serde_json::json!({ "op": "hello" }),
                first.max(limit),
            )
            .await;
            if let Err(e) = hello {
                let said = running
                    .stderr
                    .lock()
                    .map(|t| t.trim().to_string())
                    .unwrap_or_default();
                let _ = running.child.kill().await;
                return Err(if said.is_empty() {
                    format!("The {} helper did not start: {e}", self.label)
                } else {
                    format!("The {} helper did not start: {e}\n{said}", self.label)
                });
            }
            *guard = Some(running);
        }
        let running = guard.as_mut().ok_or("The helper is not running.")?;
        match Self::exchange(running, command, limit).await {
            Ok(v) => match v.get("error").and_then(Value::as_str) {
                Some(e) => Err(e.to_string()),
                None => Ok(v),
            },
            Err(e) => {
                // A helper that hung or died is started again next time.
                if let Some(mut r) = guard.take() {
                    let _ = r.child.kill().await;
                }
                Err(format!("The {} helper: {e}", self.label))
            }
        }
    }

    async fn exchange(r: &mut Running, command: &Value, limit: Duration) -> Result<Value, String> {
        let mut line = serde_json::to_string(command).map_err(|e| e.to_string())?;
        line.push('\n');
        let io = async {
            r.stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| e.to_string())?;
            r.stdin.flush().await.map_err(|e| e.to_string())?;
            let mut answer = String::new();
            loop {
                answer.clear();
                let n = r
                    .stdout
                    .read_line(&mut answer)
                    .await
                    .map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("it ended.".to_string());
                }
                let t = answer.trim();
                // Anything that is not a JSON object (a banner, a warning) is skipped.
                if t.starts_with('{') || t.starts_with('[') {
                    return serde_json::from_str::<Value>(t)
                        .map_err(|e| format!("its answer is not JSON ({e})."));
                }
            }
        };
        tokio::time::timeout(limit, io)
            .await
            .map_err(|_| format!("no answer within {} s.", limit.as_secs()))?
    }

    /// Stops the helper.
    pub async fn stop(&self) {
        if let Some(mut r) = self.inner.lock().await.take() {
            drop(r.stdin);
            if tokio::time::timeout(Duration::from_secs(2), r.child.wait())
                .await
                .is_err()
            {
                let _ = r.child.kill().await;
            }
        }
    }
}
