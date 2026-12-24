//! The `shell` tool: PowerShell on Windows, `sh` elsewhere.

use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use henia_protocol::{Event, OutputStream, ToolResult};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;

use super::{parse, Tool, ToolCtx, ToolFuture, ToolKind};
use crate::lock;

const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
/// Output kept while the command runs.
const MAX_COLLECTED_BYTES: usize = 1_000_000;
/// Output handed to the model: the beginning and the end of what was collected.
const HEAD_CHARS: usize = 10_000;
const TAIL_CHARS: usize = 20_000;

pub struct Shell;

impl Tool for Shell {
    fn name(&self) -> &str {
        "shell"
    }

    fn description(&self) -> &str {
        if cfg!(windows) {
            "Run a PowerShell command in the project folder and return its output and exit code. \
             The command is killed after the timeout (120 seconds unless timeout_seconds is given, 600 at most). \
             With background: true it starts and the call returns at once with its process id: \
             wait for it with wait_for. Secrets: write {{secret:NAME}} (not inside single quotes) \
             or list names in `secrets` to get them as environment variables. \
             Temporary files go into the folder in the HENIA_TMP variable."
        } else {
            "Run a sh command in the project folder and return its output and exit code. \
             The command is killed after the timeout (120 seconds unless timeout_seconds is given, 600 at most). \
             With background: true it starts and the call returns at once with its process id: \
             wait for it with wait_for. Secrets: write {{secret:NAME}} (not inside single quotes) \
             or list names in `secrets` to get them as environment variables. \
             Temporary files go into the folder in the HENIA_TMP variable."
        }
    }

    fn parameters(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "command": { "type": "string" },
                "timeout_seconds": { "type": "integer" },
                "background": { "type": "boolean", "description": "Start a long command (a build, a server) and return at once" },
                "secrets": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Names of secrets to set as environment variables of the same names"
                }
            },
            "required": ["command"]
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Command
    }

    fn call<'a>(&'a self, ctx: &'a ToolCtx, args: Value) -> ToolFuture<'a> {
        Box::pin(run(ctx, args))
    }
}

#[derive(Default)]
struct Collected {
    text: String,
    truncated: bool,
}

async fn run(ctx: &ToolCtx, args: Value) -> Result<ToolResult, String> {
    #[derive(Deserialize)]
    struct Args {
        command: String,
        timeout_seconds: Option<u64>,
        #[serde(default)]
        background: bool,
    }
    let args: Args = parse(args)?;
    if args.background {
        return background(ctx, &args.command).await;
    }
    let timeout = Duration::from_secs(
        args.timeout_seconds
            .unwrap_or(DEFAULT_TIMEOUT_SECS)
            .clamp(1, MAX_TIMEOUT_SECS),
    );

    let mut command = shell_command(&args.command);
    command.envs(ctx.env.iter().map(|(k, v)| (k, v)));
    let mut command = ctx.sandbox.command(command).await?;
    crate::process::for_session(&mut command, &ctx.session_id);
    command
        .current_dir(&ctx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child =
        crate::process::spawn(&mut command, henia_protocol::ProcessKind::Command, "shell")
            .map_err(|e| format!("Cannot start the shell: {e}"))?;
    let pid = child.id();
    let app = crate::apps::watch(pid, ctx.emit.clone());

    let collected = Arc::new(Mutex::new(Collected::default()));
    let mut pumps = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        pumps.push(tokio::spawn(pump(
            stdout,
            OutputStream::Stdout,
            ctx,
            collected.clone(),
            app.clone(),
        )));
    }
    if let Some(stderr) = child.stderr.take() {
        pumps.push(tokio::spawn(pump(
            stderr,
            OutputStream::Stderr,
            ctx,
            collected.clone(),
            app.clone(),
        )));
    }

    let (exit_code, timed_out) = tokio::select! {
        status = child.wait() => (status.ok().and_then(|s| s.code()), false),
        _ = tokio::time::sleep(timeout) => (None, true),
        _ = ctx.cancel.cancelled() => (None, false),
    };
    if exit_code.is_none() {
        if let Some(pid) = pid {
            kill_tree(pid).await;
        }
        let _ = child.kill().await;
    }
    if let Some(app) = &app {
        app.end();
    }
    // A surviving grandchild may keep the pipes open, so the readers get a moment and no more.
    for pump in pumps {
        let abort = pump.abort_handle();
        if tokio::time::timeout(Duration::from_secs(2), pump)
            .await
            .is_err()
        {
            abort.abort();
        }
    }

    let collected = std::mem::take(&mut *lock(&collected));
    let mut text = ctx.scrub.scrub(&collected.text).into_owned();
    if collected.truncated {
        // Output dropped after a chunk may have cut a secret: its start goes too.
        let mut held = String::new();
        text = ctx.scrub.stream(&mut held, &text);
    }
    if !timed_out {
        ctx.sandbox.explain(&mut text, exit_code);
    }
    let (output, shortened) = head_and_tail(&text);
    Ok(ToolResult::Command {
        output,
        exit_code,
        timed_out,
        truncated: collected.truncated || shortened,
    })
}

/// Starts a command that goes on after the call, its output kept for `wait_for`.
async fn background(ctx: &ToolCtx, script: &str) -> Result<ToolResult, String> {
    let mut command = shell_command(script);
    command.envs(ctx.env.iter().map(|(k, v)| (k, v)));
    let mut command = ctx.sandbox.command(command).await?;
    command
        .current_dir(&ctx.root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    crate::process::for_session(&mut command, &ctx.session_id);
    let pid = crate::wait::start_job(command, &ctx.session_id)?;
    Ok(ToolResult::Text {
        text: format!(
            "Started in the background as process {pid}. Its output is kept: wait with wait_for \
             (process_exit, or output with this process_id and a pattern), which also returns \
             the end of the output."
        ),
    })
}

#[cfg(windows)]
pub(crate) fn shell_command(script: &str) -> Command {
    // Output as UTF-8 instead of the console code page, and the exit code of the last
    // native program (or 1 for a failed cmdlet) instead of PowerShell's plain 0 or 1.
    let script = format!(
        "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8\n{script}\n\
         $heniaOk = $?; if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; if (-not $heniaOk) {{ exit 1 }}"
    );
    let mut command = Command::new("powershell.exe");
    command.args([
        "-NoLogo",
        "-NoProfile",
        "-NonInteractive",
        "-Command",
        &script,
    ]);
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

#[cfg(not(windows))]
pub(crate) fn shell_command(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]);
    // Own process group, so the whole tree can be killed at once.
    command.process_group(0);
    command
}

/// Kills the process and everything it started.
#[cfg(windows)]
pub(crate) async fn kill_tree(pid: u32) {
    let mut command = Command::new("taskkill");
    crate::process::hide_window(&mut command);
    let _ = command
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

#[cfg(not(windows))]
pub(crate) async fn kill_tree(pid: u32) {
    // A negative pid is the process group started for the command.
    let _ = Command::new("kill")
        .args(["-s", "KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
}

/// Forwards one output stream as events and into the collected text.
fn pump(
    mut reader: impl AsyncRead + Unpin + Send + 'static,
    stream: OutputStream,
    ctx: &ToolCtx,
    collected: Arc<Mutex<Collected>>,
    app: Option<Arc<crate::apps::Watch>>,
) -> impl std::future::Future<Output = ()> + Send + 'static {
    let emit = ctx.emit.clone();
    let call_id = ctx.call_id.clone();
    async move {
        let mut buffer = [0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let read = match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            pending.extend_from_slice(&buffer[..read]);
            // Keep an unfinished UTF-8 sequence at the end for the next read.
            let complete = match std::str::from_utf8(&pending) {
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => pending.len(),
            };
            let chunk = String::from_utf8_lossy(&pending[..complete]).into_owned();
            pending.drain(..complete);
            if chunk.is_empty() {
                continue;
            }
            if let Some(app) = &app {
                app.output(&chunk);
            }
            {
                let mut collected = lock(&collected);
                if collected.text.len() + chunk.len() <= MAX_COLLECTED_BYTES {
                    collected.text.push_str(&chunk);
                } else {
                    collected.truncated = true;
                }
            }
            emit(Event::ToolCallOutput {
                call_id: call_id.clone(),
                stream,
                chunk,
            });
        }
    }
}

/// Shortens long output to its beginning and end. The flag tells whether anything was dropped.
fn head_and_tail(text: &str) -> (String, bool) {
    let total = text.chars().count();
    if total <= HEAD_CHARS + TAIL_CHARS {
        return (text.to_string(), false);
    }
    let head: String = text.chars().take(HEAD_CHARS).collect();
    let tail: String = text.chars().skip(total - TAIL_CHARS).collect();
    let dropped = total - HEAD_CHARS - TAIL_CHARS;
    (
        format!("{head}\n[... {dropped} characters omitted ...]\n{tail}"),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tokio_util::sync::CancellationToken;

    fn ctx(dir: &std::path::Path, events: Arc<Mutex<Vec<Event>>>) -> ToolCtx {
        ToolCtx {
            env: Vec::new(),
            scrub: Default::default(),
            session_id: "s".into(),
            sandbox: Default::default(),
            root: dir.to_path_buf(),
            call_id: "call".into(),
            cancel: CancellationToken::new(),
            emit: Arc::new(move |event| lock(&events).push(event)),
        }
    }

    async fn shell(ctx: &ToolCtx, args: Value) -> (String, Option<i32>, bool) {
        match Shell.call(ctx, args).await.unwrap() {
            ToolResult::Command {
                output,
                exit_code,
                timed_out,
                ..
            } => (output, exit_code, timed_out),
            other => panic!("expected a command result, got {other:?}"),
        }
    }

    // The commands below mean the same in PowerShell and in sh.

    #[tokio::test]
    async fn runs_in_the_project_folder_and_streams_output() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("marker.txt"), "x").unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let ctx = ctx(dir.path(), events.clone());

        let (output, code, timed_out) =
            shell(&ctx, json!({ "command": "echo \"hello world\"; ls" })).await;
        assert!(output.contains("hello world"), "{output}");
        assert!(output.contains("marker.txt"), "{output}");
        assert_eq!((code, timed_out), (Some(0), false));
        let streamed: String = lock(&events)
            .iter()
            .map(|event| match event {
                Event::ToolCallOutput { chunk, call_id, .. } if call_id == "call" => chunk.as_str(),
                _ => "",
            })
            .collect();
        assert_eq!(streamed, output);
    }

    #[tokio::test]
    async fn reports_exit_code_and_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), Arc::default());
        assert_eq!(shell(&ctx, json!({ "command": "exit 3" })).await.1, Some(3));
        let (output, code, _) = shell(&ctx, json!({ "command": "cat no-such-file.txt" })).await;
        assert!(!output.is_empty());
        assert_ne!(code, Some(0));
    }

    #[tokio::test]
    async fn non_ascii_output_survives() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), Arc::default());
        let (output, _, _) = shell(&ctx, json!({ "command": "echo \"привет, мир\"" })).await;
        assert!(output.contains("привет, мир"), "{output}");
    }

    #[tokio::test]
    async fn timeout_kills_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), Arc::default());
        let started = Instant::now();
        let (_, code, timed_out) =
            shell(&ctx, json!({ "command": "sleep 30", "timeout_seconds": 1 })).await;
        assert_eq!((code, timed_out), (None, true));
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[tokio::test]
    async fn cancel_kills_the_command() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path(), Arc::default());
        let cancel = ctx.cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            cancel.cancel();
        });
        let started = Instant::now();
        let (_, code, timed_out) = shell(&ctx, json!({ "command": "sleep 30" })).await;
        assert_eq!((code, timed_out), (None, false));
        assert!(started.elapsed() < Duration::from_secs(15));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_server_the_command_starts_is_announced_and_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let events = Arc::new(Mutex::new(Vec::new()));
        let ctx = ctx(dir.path(), events.clone());
        let command = "$l = [System.Net.Sockets.TcpListener]::new([ipaddress]::Loopback, 0);                        $l.Start(); $p = $l.LocalEndpoint.Port;                        Write-Output \"  Local:   http://localhost:$p/\"; Start-Sleep -Seconds 6; $l.Stop()";
        let (output, code, _) = shell(&ctx, json!({ "command": command })).await;
        assert_eq!(code, Some(0), "{output}");
        let url = output
            .trim()
            .trim_start_matches("Local:")
            .trim()
            .to_string();
        let apps: Vec<(String, bool)> = lock(&events)
            .iter()
            .filter_map(|event| match event {
                Event::LocalApp { url, running, .. } => Some((url.clone(), *running)),
                _ => None,
            })
            .collect();
        assert_eq!(apps, [(url.clone(), true), (url, false)]);
    }

    #[test]
    fn long_output_keeps_head_and_tail() {
        let text = "a".repeat(HEAD_CHARS) + &"b".repeat(5) + &"c".repeat(TAIL_CHARS);
        let (short, shortened) = head_and_tail(&text);
        assert!(shortened);
        assert!(short.contains("[... 5 characters omitted ...]"));
        assert!(short.starts_with('a') && short.ends_with('c'));
        assert_eq!(head_and_tail("short"), ("short".to_string(), false));
    }
}
