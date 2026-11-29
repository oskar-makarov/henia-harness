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
