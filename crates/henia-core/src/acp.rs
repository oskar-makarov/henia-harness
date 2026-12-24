//! A JSON-RPC 2.0 connection to an agent process over stdio, as the Agent Client
//! Protocol uses it: one JSON message per line on stdin and stdout, logs on stderr.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::agents::Launch;
use crate::lock;

/// The next line of an agent's output, or `None` at its end. A line that is not valid UTF-8
/// (an error message in the console's own code page, as on a Russian Windows) is read with
/// replacement characters: `Lines::next_line` fails on it and a reader that stops there
/// leaves the pipe undrained, so the agent blocks, or ends the whole connection.
async fn next_line<R: AsyncBufReadExt + Unpin>(
    reader: &mut R,
    buffer: &mut Vec<u8>,
) -> Option<String> {
    buffer.clear();
    match reader.read_until(b'\n', buffer).await {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            let line = String::from_utf8_lossy(buffer);
            Some(line.trim_end_matches(['\n', '\r']).to_string())
        }
    }
}

/// A request or notification the agent sent to Henia.
#[derive(Debug)]
pub enum Incoming {
    /// Completes after earlier notifications have been applied by the consumer.
    Drain { done: oneshot::Sender<()> },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
        /// When it came, in milliseconds: it may wait in line before it is looked at.
        at: u64,
    },
}

/// An error answer from the agent.
#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Value,
}

/// The code of an error Henia makes itself: the process ended.
pub(crate) const GONE: i64 = -32099;

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

pub struct Connection {
    writer: mpsc::UnboundedSender<String>,
    incoming: mpsc::WeakUnboundedSender<Incoming>,
    pending: Pending,
    next_id: AtomicU64,
    child: Mutex<Option<Child>>,
    pid: Option<u32>,
    resource_lease: Mutex<Option<crate::pool::Permit>>,
    #[cfg(windows)]
    job: Mutex<Option<win32job::Job>>,
    /// Cancelled when the agent's output ends.
    pub closed: CancellationToken,
    stderr: Arc<Mutex<VecDeque<String>>>,
}

impl Connection {
    /// Starts the agent in `cwd`. Messages the agent sends arrive on the returned channel.
    pub fn spawn(
        launch: &Launch,
        cwd: &Path,
        kind: henia_protocol::ProcessKind,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>), String> {
        Self::spawn_watched(launch, cwd, kind, None)
    }

    /// Like `spawn`, also passing every line the agent writes to stderr to `stderr_lines`,
    /// where a sign-in prints the page to open.
    pub fn spawn_watched(
        launch: &Launch,
        cwd: &Path,
        kind: henia_protocol::ProcessKind,
        stderr_lines: Option<mpsc::UnboundedSender<String>>,
    ) -> Result<(Arc<Self>, mpsc::UnboundedReceiver<Incoming>), String> {
        let mut command = Command::new(&launch.program);
        command
            .args(&launch.args)
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::process::hide_window(&mut command);
        let mut child = crate::process::spawn(&mut command, kind, &launch.name)
            .map_err(|e| format!("Cannot start {}: {e}", launch.name))?;
        #[cfg(windows)]
        let job = crate::process::child_job(&child);
        let (Some(mut stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(format!("Cannot connect to {}.", launch.name));
        };

        let closed = CancellationToken::new();
        let writer_closed = closed.clone();
        let (writer, mut outgoing) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            loop {
                let line = tokio::select! {
                    _ = writer_closed.cancelled() => break,
                    line = outgoing.recv() => match line { Some(line) => line, None => break },
                };
                if stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(b"\n").await.is_err()
                {
                    break;
                }
                let _ = stdin.flush().await;
            }
        });

        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let tail = stderr_tail.clone();
        let stderr_closed = closed.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr);
            let mut buffer = Vec::new();
            loop {
                let line = tokio::select! {
                    _ = stderr_closed.cancelled() => break,
                    line = next_line(&mut lines, &mut buffer) => match line { Some(line) => line, None => break },
                };
                if let Some(sink) = &stderr_lines {
                    let _ = sink.send(line.clone());
                }
                let mut tail = lock(&tail);
                tail.push_back(line);
                if tail.len() > 20 {
                    tail.pop_front();
                }
            }
        });

        let pending: Pending = Arc::default();
        let (incoming, received) = mpsc::unbounded_channel();
        let incoming_weak = incoming.downgrade();
        let (reader_pending, reader_closed) = (pending.clone(), closed.clone());
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout);
            let mut buffer = Vec::new();
            loop {
                let line = tokio::select! {
                    _ = reader_closed.cancelled() => break,
                    line = next_line(&mut lines, &mut buffer) => match line { Some(line) => line, None => break },
                };
                // Anything that is not a JSON-RPC message is ignored.
                let Ok(message) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                route(message, &reader_pending, &incoming);
            }
            reader_closed.cancel();
            // Requests still waiting get an error.
            lock(&reader_pending).clear();
        });

        let pid = child.id();
        let connection = Arc::new(Self {
            writer,
            incoming: incoming_weak,
            pending,
            next_id: AtomicU64::new(1),
            child: Mutex::new(Some(child)),
            pid,
            resource_lease: Mutex::new(None),
            #[cfg(windows)]
            job: Mutex::new(job),
            closed,
            stderr: stderr_tail,
        });
        // Descendants can inherit the CLI's pipes. Root exit must fail outstanding RPCs
        // even if an MCP child still holds stdout open, otherwise no turn ever finishes.
        let weak = Arc::downgrade(&connection);
        let stopped = connection.closed.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => return,
                    _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {}
                }
                let Some(connection) = weak.upgrade() else {
                    return;
                };
                let exited = lock(&connection.child)
                    .as_mut()
                    .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))));
                if exited {
                    connection.shutdown().await;
                    return;
                }
            }
        });
        Ok((connection, received))
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.request_as(id, method, params).await
    }

    /// A request of the Model Context Protocol: the server is told when the caller stops
    /// waiting for the answer.
    pub(crate) async fn request_or_cancel(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, RpcError> {
        struct Waiting<'a>(&'a Connection, u64);
        impl Drop for Waiting<'_> {
            fn drop(&mut self) {
                if lock(&self.0.pending).remove(&self.1).is_some() {
                    let params = json!({ "requestId": self.1 });
                    self.0.notify("notifications/cancelled", params);
                }
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let _waiting = Waiting(self, id);
        self.request_as(id, method, params).await
    }

    async fn request_as(&self, id: u64, method: &str, params: Value) -> Result<Value, RpcError> {
        let (answer, answered) = oneshot::channel();
        lock(&self.pending).insert(id, answer);
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        let gone = || RpcError {
            code: GONE,
            message: self.exit_message(),
            data: Value::Null,
        };
        let result = tokio::select! {
            answer = answered => answer.unwrap_or_else(|_| Err(gone())),
            _ = self.closed.cancelled() => {
                lock(&self.pending).remove(&id);
                Err(gone())
            }
        };
        if matches!(
            method,
            "session/prompt"
                | "session/load"
                | "session/resume"
                | "session/fork"
                | "session/set_config_option"
                | "session/set_model"
                | "session/set_mode"
        ) {
            if let Some(incoming) = self.incoming.upgrade() {
                let (done, drained) = oneshot::channel();
                let _ = incoming.send(Incoming::Drain { done });
                tokio::select! {
                    _ = drained => {},
                    _ = self.closed.cancelled() => {},
                }
            }
        }
        result
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn respond(&self, id: Value, result: Result<Value, RpcError>) {
        let message = match result {
            Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
            Err(error) => json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": error.code, "message": error.message }
            }),
        };
        self.send(message);
    }

    fn send(&self, message: Value) {
        let _ = self.writer.send(message.to_string());
    }

    /// What the agent said on stderr before its output ended.
    pub fn exit_message(&self) -> String {
        let tail: Vec<String> = lock(&self.stderr).iter().cloned().collect();
        let tail = tail.join("\n");
        if tail.trim().is_empty() {
            "The agent process stopped.".into()
        } else {
            format!("The agent process stopped. Its last messages:\n{tail}")
        }
    }

    /// Ends the agent process and everything it started.
    pub async fn shutdown(&self) {
        self.closed.cancel();
        lock(&self.pending).clear();
        let child = lock(&self.child).take();
        if let Some(mut child) = child {
            #[cfg(windows)]
            let job_owned = {
                let job = lock(&self.job).take();
                let owned = job.is_some();
                drop(job);
                owned
            };
            // A process that already exited may have had its pid reused. The private job
            // also covers descendants after their original parent exited.
            #[cfg(windows)]
            if !job_owned && matches!(child.try_wait(), Ok(None)) {
                if let Some(pid) = child.id() {
                    crate::tools::kill_tree(pid).await;
                }
            }
            #[cfg(not(windows))]
            if let Some(pid) = self.pid {
                // The process group survives its original parent until the last member
                // exits, so it also covers an MCP child left by an exited CLI.
                crate::tools::kill_tree(pid).await;
            }
            let _ = child.kill().await;
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await;
            if let Some(pid) = self.pid {
                crate::process::unregister(pid);
            }
            lock(&self.resource_lease).take();
        }
    }

    pub(crate) async fn has_live_server(&self) -> bool {
        let Some(pid) = self.pid else { return true };
        // Unknown is protected, rather than treating a failed system scan as no server.
        tokio::task::spawn_blocking(move || crate::process::tree_has_listener(pid))
            .await
            .ok()
            .flatten()
            != Some(false)
    }

    pub(crate) fn has_pending_requests(&self) -> bool {
        !lock(&self.pending).is_empty()
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.pid
    }

    pub(crate) fn resource_lease(&self, permit: crate::pool::Permit) {
        let mut lease = lock(&self.resource_lease);
        if !self.closed.is_cancelled() {
            *lease = Some(permit);
        }
    }

    pub(crate) fn resources_settled(&self) {
        if let Some(permit) = lock(&self.resource_lease).as_ref() {
            permit.settled();
        }
    }
}

fn route(message: Value, pending: &Pending, incoming: &mpsc::UnboundedSender<Incoming>) {
    let method = message["method"].as_str().map(str::to_string);
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match (method, message.get("id").cloned()) {
        (Some(method), Some(id)) if !id.is_null() => {
            let _ = incoming.send(Incoming::Request { id, method, params });
        }
        (Some(method), _) => {
            let _ = incoming.send(Incoming::Notification {
                method,
                params,
                at: crate::now_ms(),
            });
        }
        (None, Some(id)) => {
            let Some(answer) = id.as_u64().and_then(|id| lock(pending).remove(&id)) else {
                return;
            };
            let result = match message.get("error").filter(|e| !e.is_null()) {
                Some(error) => Err(RpcError {
                    code: error["code"].as_i64().unwrap_or(-32603),
                    message: error["message"]
                        .as_str()
                        .unwrap_or("unknown error")
                        .to_string(),
                    data: error["data"].clone(),
                }),
                None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
            };
            let _ = answer.send(result);
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_line_that_is_not_utf8_does_not_end_the_output() {
        // An error message in the Russian OEM code page 866 between two JSON lines.
        let mut output: Vec<u8> = b"{\"a\":1}\r\n".to_vec();
        output.extend_from_slice(&[
            0x8D, 0xA5, b' ', 0xE3, 0xA4, 0xA0, 0xA5, 0xE2, 0xE1, 0xEF, b'\n',
        ]);
        output.extend_from_slice(b"{\"b\":2}\n{\"c\":3}");
        let mut reader = BufReader::new(&output[..]);
        let mut buffer = Vec::new();
        let mut lines = Vec::new();
        while let Some(line) = next_line(&mut reader, &mut buffer).await {
            lines.push(line);
        }
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0], "{\"a\":1}");
        assert_eq!(lines[2], "{\"b\":2}");
        assert_eq!(lines[3], "{\"c\":3}", "the last line has no newline");
    }
}
