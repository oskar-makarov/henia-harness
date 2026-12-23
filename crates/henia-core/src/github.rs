//! The user's own `gh` (the GitHub CLI), run by Henia. Henia never asks for its token, reads
//! or keeps it: `gh` signs in and sends the requests itself.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::lock;

/// Output kept of an answer, unless the call asks for the end of a log.
const ANSWER_BYTES: usize = 8 * 1024 * 1024;
const ERROR_BYTES: usize = 64 * 1024;
const TIMEOUT: Duration = Duration::from_secs(45);

/// One run of `gh`.
#[derive(Clone, Debug, Default)]
pub struct Call {
    pub args: Vec<String>,
    /// Given on the standard input, so it is not seen in the list of processes.
    pub input: Option<String>,
    /// Keep only the last bytes of the output: a log ends with what went wrong.
    pub tail: Option<usize>,
    /// `gh` reads the repository of the folder it runs in. Without it the call names its
    /// repository itself, and nothing of the project's git settings is read.
    pub in_project: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub code: i32,
    pub out: String,
    pub err: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// `gh` is not installed.
    Missing,
    TimedOut,
    Failed(String),
}

type Runner = Arc<dyn Fn(&Call) -> Result<Reply, Fault> + Send + Sync>;

fn fakes() -> &'static Mutex<HashMap<PathBuf, Runner>> {
    static FAKES: OnceLock<Mutex<HashMap<PathBuf, Runner>>> = OnceLock::new();
    FAKES.get_or_init(Default::default)
}

/// Tests answer for `gh` in a project folder. From the first call on, no folder of this
/// process reaches the real program.
pub fn set_gh_for_tests(
    project: &Path,
    runner: impl Fn(&Call) -> Result<Reply, Fault> + Send + Sync + 'static,
) {
    lock(fakes()).insert(project.to_path_buf(), Arc::new(runner));
}

fn fake(project: &Path) -> Option<Runner> {
    let fakes = lock(fakes());
    if let Some(runner) = fakes.get(project) {
        return Some(runner.clone());
    }
    let testing = cfg!(test) || !fakes.is_empty();
    testing
        .then(|| -> Runner { Arc::new(|_: &Call| Err(Fault::Failed("no gh in this test".into()))) })
}

pub(crate) async fn run(project: &Path, call: Call) -> Result<Reply, Fault> {
    if let Some(fake) = fake(project) {
        return fake(&call);
    }
    start("gh", project, call).await
}

async fn start(program: &str, project: &Path, call: Call) -> Result<Reply, Fault> {
    let mut command = Command::new(program);
    crate::process::hide_window(&mut command);
    command
        .args(&call.args)
        .current_dir(if call.in_project {
            project.to_path_buf()
        } else {
            std::env::temp_dir()
        })
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        // Both print requests, headers included.
        .env_remove("GH_DEBUG")
        .env_remove("DEBUG")
        .env_remove("GH_FORCE_TTY")
        .stdin(if call.input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Fault::Missing,
        _ => Fault::Failed(format!("Cannot run gh: {e}")),
    })?;
    let stdin = child.stdin.take();
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let work = async {
        let write = async {
            if let (Some(mut stdin), Some(input)) = (stdin, &call.input) {
                let _ = stdin.write_all(input.as_bytes()).await;
            }
        };
        let (_, out, err, status) = tokio::join!(
            write,
            read_end(stdout, call.tail.unwrap_or(ANSWER_BYTES)),
            read_end(stderr, ERROR_BYTES),
            child.wait()
        );
        let status = status.map_err(|e| Fault::Failed(format!("Cannot run gh: {e}")))?;
        Ok(Reply {
            code: status.code().unwrap_or(-1),
            out,
            err,
        })
    };
    tokio::time::timeout(TIMEOUT, work)
        .await
        .unwrap_or(Err(Fault::TimedOut))
}

/// The last `keep` bytes of a stream, read to its end without holding more than twice that.
async fn read_end(stream: Option<impl AsyncRead + Unpin>, keep: usize) -> String {
    let Some(mut stream) = stream else {
        return String::new();
    };
    let mut kept = Vec::new();
    let mut chunk = vec![0u8; 32 * 1024];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > keep * 2 {
            kept.drain(..kept.len() - keep);
        }
    }
    let from = kept.len().saturating_sub(keep);
    String::from_utf8_lossy(&kept[from..]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn runs_a_program_with_input_and_tells_when_there_is_none() {
        let here = std::env::temp_dir();
        let missing = start("henia-no-such-gh", &here, Call::default()).await;
        assert_eq!(missing.unwrap_err(), Fault::Missing);
        // git stands in for a program that reads its input, answers and exits with a code.
        let hashed = start(
            "git",
            &here,
            Call {
                args: vec!["hash-object".into(), "--stdin".into()],
                input: Some("hello\n".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (hashed.code, hashed.out.trim()),
            (0, "ce013625030ba8dba906f756967f9e9ca394464a")
        );
        let wrong = start(
            "git",
            &here,
            Call {
                args: vec!["no-such-command".into()],
                ..Default::default()
            },
        )
        .await
        .unwrap();
        assert!(wrong.code != 0 && wrong.err.contains("no-such-command"));
    }

    #[tokio::test]
    async fn a_log_keeps_its_end() {
        let text = format!("{}the end", "x".repeat(200_000));
        assert_eq!(read_end(Some(text.as_bytes()), 7).await, "the end");
    }
}
