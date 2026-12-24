use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// A connection profile. Credentials stay in its browser profile, never in this record.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Space {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub url: String,
    #[serde(default)]
    pub projects: Vec<SpaceProject>,
    #[serde(default)]
    pub engines: Vec<SpaceEngine>,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub policy: SpacePolicy,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub runtime_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpaceProject {
    pub id: String,
    pub name: String,
    pub repo: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpaceEngine {
    pub id: String,
    pub name: String,
    pub executable: String,
    pub version: Option<String>,
    /// An installed program can be detected without having a supported chat protocol.
    pub protocol: Option<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpacePolicy {
    pub production_branch: Option<String>,
    pub demo_branch: Option<String>,
    pub notes: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpaceSession {
    pub id: String,
    /// The native CLI conversation UUID, distinct from the platform's row ID.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub native_id: Option<String>,
    pub project: String,
    pub cwd: String,
    pub tool: String,
    pub title: String,
    pub started: f64,
    pub last: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpaceSessionEvent {
    #[ts(type = "number")]
    pub id: u64,
    pub ts: f64,
    pub role: String,
    pub kind: String,
    pub text: String,
    pub tool: Option<String>,
    #[ts(type = "number")]
    pub tin: u64,
    #[ts(type = "number")]
    pub tout: u64,
}

/// What was found out about a server before Henia puts anything on it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SshCheck {
    pub host: String,
    /// `None`: Henia can work there.
    pub problem: Option<SshProblem>,
    /// The key the server showed, when it is unknown or another one than before.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub fingerprint: Option<String>,
    /// What `ssh` or the server said, short.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub detail: Option<String>,
    /// The system and the architecture, such as "Ubuntu 24.04.1 LTS, x86_64".
    #[serde(default)]
    #[ts(optional = nullable)]
    pub system: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub free_mb: Option<u32>,
    /// Henia's version on the server, when it is there already.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub installed: Option<String>,
}

/// Why a server cannot be used, for the interface to say what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SshProblem {
    /// This computer has no `ssh`.
    NoSsh,
    /// Not a name of a host.
    BadHost,
    /// The server's key is not among the known ones. The user compares it and accepts it in
    /// their own terminal; Henia never does.
    UnknownKey,
    /// The key is another one than before.
    ChangedKey,
    /// The key of the user was not accepted, or needs its passphrase.
    Auth,
    Unreachable,
    NotLinux,
    /// Only 64-bit x86.
    Arch,
    NoPython,
    OldPython,
    /// The system libraries are older than the core needs.
    OldSystem,
    NoSpace,
    /// The home folder belongs to or is writable by someone else, or runs no programs.
    Home,
    Other,
}

/// What to do with Henia on a server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SshAction {
    /// Only looks: the state, and folders with a repository.
    Look,
    /// Puts the signed package into a folder of its own in the home folder and starts it.
    Install,
    /// Replaces it with this version. While someone's turn goes on only with `force`.
    Update { force: bool },
    /// Stops it. While someone's turn goes on only with `force`.
    Stop { force: bool },
    /// What `Remove` would delete.
    Preview,
    /// Stops it and deletes its folder with the sessions. Projects stay.
    Remove,
    /// A folder on the server to work in.
    AddProject { path: String },
    /// Takes a folder off the list. Nothing on the server changes.
    DropProject { path: String },
}

/// Henia on a server, after an action.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SshServer {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub installed: Option<String>,
    /// The version this Henia installs.
    pub offered: String,
    pub running: bool,
    /// A turn goes on: nothing was changed, unless the user insisted.
    pub busy: bool,
    /// Folders with a git repository in the home folder, near its top.
    #[serde(default)]
    pub found: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub removal: Option<SshRemoval>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SshRemoval {
    pub path: String,
    pub size_mb: u32,
    pub sessions: u32,
    /// Working copies of projects made by sessions: changes that were not merged go with them.
    pub copies: u32,
}
