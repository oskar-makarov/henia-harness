//! Commands that can read everything and write only to the folders they are given.
//!
//! Henia starts its own executable again with [`FLAG`] in front of the real command, and
//! that second process limits itself before it starts the command, so every child of the
//! command is limited too. The folders come in [`POLICY_VAR`]. When a limit cannot be put
//! in place the command does not run: [`main`] ends with [`NOT_APPLIED`] instead.
//!
//! - Linux: Landlock from its third version (kernel 6.2; the older ones let any file be
//!   truncated), else bubblewrap when it works here, else nothing. The network is cut with
//!   seccomp. The process becomes the command (`exec`), so its id stays.
//! - macOS: `sandbox-exec` with a profile made by [`seatbelt::profile`].
//! - Windows: a token of low integrity. Everything without a label counts as medium, and a
//!   low process cannot write, delete, rename or change the rights of it. The allowed
//!   folders get a low label ([`prepare`]). A label names no project: the commands of one
//!   can also write to the prepared folders of another, but see [`Level`]. The two other ways were tried and dropped: a
//!   write-restricted token still deletes files anywhere, because deleting is not a write
//!   for it, and an app container reads nothing of the user's without changing the rights
//!   of every folder. The network cannot be cut this way.
//!
//! What it is not: protection from a program written to break out. A program can still ask
//! another one that runs outside, over a local socket or a pipe, to do something for it.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod linux;
pub mod seatbelt;
#[cfg(windows)]
mod windows;

/// `<henia> --sandbox <program> <arguments>`: runs the program limited.
pub const FLAG: &str = "--sandbox";
/// `<henia> --sandbox-bash <script>`: the same for a script of bash, as Claude Code passes
/// it to its `CLAUDE_CODE_SHELL_PREFIX`.
pub const BASH_FLAG: &str = "--sandbox-bash";
/// The [`Policy`] as JSON. It is not passed on to the command.
pub const POLICY_VAR: &str = "HENIA_SANDBOX";
/// The exit code when the limits could not be put in place and nothing ran.
pub const NOT_APPLIED: i32 = 125;

/// Windows: labels only go up and down, so two folders cannot be closed to each other. A
/// copy of a project is put below the project: its commands cannot write to the project.
/// Folders both write to are prepared for `Copy`. Other systems have no use for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Level {
    #[default]
    Project,
    Copy,
}

/// What a command may do besides reading.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    /// Folders, and single files, it may write to. They exist and are canonical.
    pub write: Vec<PathBuf>,
    pub block_network: bool,
    /// Variables for the command alone, `None` to take one away. The process that limits
    /// itself does not get them: some (`LD_PRELOAD`, `PATH`) would run code in it first.
    #[serde(default)]
    pub env: Vec<(String, Option<String>)>,
    #[serde(default)]
    pub level: Level,
    /// Windows: the private copy of Git for Windows, see [`private_git`].
    #[serde(default)]
    pub git: Option<PrivateGit>,
}

/// Git for Windows runs its hooks and scripts in a shell whose processes share memory by a
/// name made from the folder it is installed in. A limited process cannot open what an
/// ordinary one (a Git Bash window, another agent) made there, and ends at once. Its own
/// copy of the shell in another folder, one for each [`Level`], has a name of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivateGit {
    pub installed: PathBuf,
    pub copy: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    LowIntegrity,
    Landlock,
    Bubblewrap,
    Seatbelt,
}

/// What this computer can do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Support {
    /// `Err` says why commands cannot be limited here.
    pub method: Result<Method, String>,
    /// Whether the network can be cut.
    pub network: bool,
}

pub fn support() -> &'static Support {
    static SUPPORT: std::sync::OnceLock<Support> = std::sync::OnceLock::new();
    SUPPORT.get_or_init(detect)
}

#[cfg(windows)]
fn detect() -> Support {
    Support {
        method: Ok(Method::LowIntegrity),
        network: false,
    }
}

#[cfg(target_os = "linux")]
fn detect() -> Support {
    linux::detect()
}

#[cfg(target_os = "macos")]
fn detect() -> Support {
    let found = Path::new(seatbelt::PROGRAM).is_file();
    Support {
        method: if found {
            Ok(Method::Seatbelt)
        } else {
            Err(format!("{} was not found.", seatbelt::PROGRAM))
        },
        network: found,
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn detect() -> Support {
    Support {
        method: Err("This system is not supported.".into()),
        network: false,
    }
}

/// Makes a folder ready to be written to by limited commands. Only Windows needs it: the
/// folder and everything in it gets a low label, once. Links in it are not followed.
/// The first time takes a while in a big folder.
pub fn prepare(folder: &Path, level: Level) -> Result<(), String> {
    #[cfg(windows)]
    return windows::label(folder, level);
    #[cfg(not(windows))]
    {
        let _ = (folder, level);
        Ok(())
    }
}

/// Takes back what [`prepare`] did.
pub fn restore(folder: &Path) -> Result<(), String> {
    #[cfg(windows)]
    return windows::unlabel(folder);
    #[cfg(not(windows))]
    {
        let _ = folder;
        Ok(())
    }
}

/// Windows: makes, or finds, the private copy of Git for Windows in `folder`. `None` when
/// it is not installed.
pub fn private_git(folder: &Path, level: Level) -> Result<Option<PrivateGit>, String> {
    #[cfg(windows)]
    return windows::private_git(folder, level);
    #[cfg(not(windows))]
    {
        let _ = (folder, level);
        Ok(None)
    }
}

/// The part of the executable started with [`FLAG`] or [`BASH_FLAG`]. `args` are the
/// arguments from the flag on. Returns the exit code; on Unix it returns only on failure.
pub fn main(args: Vec<std::ffi::OsString>) -> i32 {
    match start(args) {
        Ok(code) => code,
        Err(error) => {
            eprintln!(
                "Henia: the isolation could not be applied, so the command did not run. {error}"
            );
            NOT_APPLIED
        }
    }
}

fn start(mut args: Vec<std::ffi::OsString>) -> Result<i32, String> {
    let policy = std::env::var(POLICY_VAR).map_err(|_| format!("{POLICY_VAR} is not set."))?;
    let policy: Policy =
        serde_json::from_str(&policy).map_err(|e| format!("{POLICY_VAR} cannot be read: {e}"))?;
    if args.len() < 2 {
        return Err("There is no command.".into());
    }
    let flag = args.remove(0);
    if flag == BASH_FLAG {
        let bash = match &policy.git {
            Some(git) => git.copy.join("bin").join("bash.exe"),
            None => PathBuf::from("bash"),
        };
        args.insert(0, "-c".into());
        args.insert(0, bash.into());
    }
    let mut command = std::process::Command::new(&args[0]);
    command.args(&args[1..]);
    for (name, value) in &policy.env {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    command.env_remove(POLICY_VAR);
    run(&policy, command)
}

#[cfg(windows)]
fn run(policy: &Policy, command: std::process::Command) -> Result<i32, String> {
    windows::run(policy, command)
}

#[cfg(target_os = "linux")]
fn run(policy: &Policy, command: std::process::Command) -> Result<i32, String> {
    linux::run(policy, command)
}

#[cfg(target_os = "macos")]
fn run(policy: &Policy, command: std::process::Command) -> Result<i32, String> {
    support().method.clone()?;
    let mut outer = std::process::Command::new(seatbelt::PROGRAM);
    outer
        .args(["-p", &seatbelt::profile(policy)])
        .arg(command.get_program())
        .args(command.get_args());
    Err(become_command(with_env_of(outer, &command)))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn run(_policy: &Policy, _command: std::process::Command) -> Result<i32, String> {
    Err("This system is not supported.".into())
}

/// Another program that starts the command passes the command's environment on.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn with_env_of(
    mut outer: std::process::Command,
    command: &std::process::Command,
) -> std::process::Command {
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => outer.env(name, value),
            None => outer.env_remove(name),
        };
    }
    outer
}

/// Replaces this process with the command. Returns only when that fails.
#[cfg(unix)]
fn become_command(mut command: std::process::Command) -> String {
    use std::os::unix::process::CommandExt;
    let error = command.exec();
    format!(
        "Cannot start {}: {error}",
        command.get_program().to_string_lossy()
    )
}
