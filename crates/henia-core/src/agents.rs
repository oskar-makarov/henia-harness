//! External agents: finding agent CLIs, the ACP registry, installing adapters and agents
//! from npm into Henia's data folder, and the command line that starts an agent.
//!
//! Henia only starts installed programs. Signing in stays with each agent's own CLI:
//! Henia never copies or passes on its credentials. Whether an agent is signed in comes
//! from the CLI's own status command or from which of its files exist.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use henia_protocol::{
    AcpSupport, AgentInfo, AgentRegistry, AgentStatus, CustomAgent, RegistryAgent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

pub const REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";

/// An agent CLI Henia knows how to find. `id` is its id in the ACP registry.
struct Known {
    id: &'static str,
    name: &'static str,
    binary: &'static str,
    acp: KnownAcp,
    login: &'static str,
    /// How Henia tells whether the CLI is signed in.
    check: Check,
    /// How Henia runs the CLI's own sign-in in the background.
    sign_in: SignInHow,
    /// The arguments the CLI signs in with in a terminal.
    terminal: &'static [&'static str],
}

#[derive(Clone, Copy)]
enum Check {
    /// `claude auth status` prints JSON with `loggedIn`.
    Claude,
    /// `codex login status` prints "Logged in" or "Not logged in".
    Codex,
    /// `~/.gemini`: the chosen way to sign in and the stored Google sign-in.
    Gemini,
    /// `~/.qwen`, the same way as Gemini CLI.
    Qwen,
    /// `~/.copilot/config.json` lists signed-in GitHub users.
    Copilot,
    Unknown,
}

/// How an agent's sign-in runs without a terminal.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SignInHow {
    /// The CLI with these arguments prints a page to open and may read a pasted code.
    Run(&'static [&'static str]),
    /// The agent signs in over ACP: `authenticate` with this method, or the first one that
    /// signs in through a browser.
    Acp(Option<&'static str>),
    /// Only in a terminal.
    Terminal,
}

enum KnownAcp {
    /// The CLI speaks ACP when started with these arguments.
    Native(&'static [&'static str]),
    /// An npm package speaks ACP on the CLI's behalf.
    Adapter(&'static str),
}

const KNOWN: &[Known] = &[
    Known {
        id: "claude-acp",
        name: "Claude Code",
        binary: "claude",
        acp: KnownAcp::Adapter("@agentclientprotocol/claude-agent-acp"),
        login: "Sign in by running `claude auth login` in a terminal.",
        check: Check::Claude,
        sign_in: SignInHow::Run(&["auth", "login", "--claudeai"]),
        terminal: &["auth", "login"],
    },
    Known {
        id: "codex-acp",
        name: "Codex",
        binary: "codex",
        acp: KnownAcp::Adapter("@agentclientprotocol/codex-acp"),
        login: "Sign in by running `codex login` in a terminal.",
        check: Check::Codex,
        sign_in: SignInHow::Run(&["login"]),
        terminal: &["login"],
    },
    Known {
        id: "gemini",
        name: "Gemini CLI",
        binary: "gemini",
        acp: KnownAcp::Native(&["--acp"]),
        login: "Sign in by running `gemini` in a terminal.",
        check: Check::Gemini,
        sign_in: SignInHow::Acp(Some("oauth-personal")),
        terminal: &[],
    },
    Known {
        id: "qwen-code",
        name: "Qwen Code",
        binary: "qwen",
        acp: KnownAcp::Native(&["--acp"]),
        login: "Sign in by running `qwen` in a terminal.",
        check: Check::Qwen,
        sign_in: SignInHow::Acp(Some("qwen-oauth")),
        terminal: &[],
    },
    Known {
        id: "github-copilot-cli",
        name: "GitHub Copilot",
        binary: "copilot",
        acp: KnownAcp::Native(&["--acp"]),
        login: "Sign in by running `copilot` in a terminal, then `/login`.",
        check: Check::Copilot,
        sign_in: SignInHow::Acp(None),
        terminal: &[],
    },
    Known {
        id: "opencode",
        name: "OpenCode",
        binary: "opencode",
        acp: KnownAcp::Native(&["acp"]),
        login: "Sign in by running `opencode auth login` in a terminal.",
        check: Check::Unknown,
        sign_in: SignInHow::Terminal,
        terminal: &["auth", "login"],
    },
    Known {
        id: "goose",
        name: "goose",
        binary: "goose",
        acp: KnownAcp::Native(&["acp"]),
        login: "Configure it by running `goose configure` in a terminal.",
        check: Check::Unknown,
        sign_in: SignInHow::Terminal,
        terminal: &["configure"],
    },
    Known {
        id: "cline",
        name: "Cline",
        binary: "cline",
        acp: KnownAcp::Native(&["--acp"]),
        login: "Sign in by running `cline` in a terminal.",
        check: Check::Unknown,
        sign_in: SignInHow::Terminal,
        terminal: &[],
    },
    Known {
        id: "cursor",
        name: "Cursor",
        binary: "cursor-agent",
        acp: KnownAcp::Native(&["acp"]),
        login: "Sign in by running `cursor-agent login` in a terminal.",
        check: Check::Unknown,
        sign_in: SignInHow::Terminal,
        terminal: &["login"],
    },
    Known {
        id: "kilo",
        name: "Kilo",
        binary: "kilo",
        acp: KnownAcp::Native(&["acp"]),
        login: "Sign in by running `kilo` in a terminal.",
        check: Check::Unknown,
        sign_in: SignInHow::Terminal,
        terminal: &[],
    },
];

/// How to sign in to a known agent, in its own CLI.
pub fn login_hint(id: &str) -> Option<&'static str> {
    KNOWN.iter().find(|k| k.id == id).map(|k| k.login)
}

/// Whether an agent's error means its CLI is not signed in. The same words come from
/// starting the agent and from a turn it could not run.
pub fn is_sign_in_error(code: Option<i64>, message: &str) -> bool {
    // -32000 is ACP's "authentication required".
    if code == Some(-32000) {
        return true;
    }
    let lower = message.to_lowercase();
    [
        "auth",
        "sign in",
        "signed in",
        "log in",
        "logged in",
        "login",
        "oauth",
        "credential",
        "unauthorized",
        "401",
    ]
    .iter()
    .any(|word| lower.contains(word))
}

/// Programs that stand in for an agent CLI without being it, such as the shim VS Code puts
/// on the path for GitHub Copilot: it only says that the real CLI is missing.
fn is_stand_in(path: &Path) -> bool {
    path.to_string_lossy()
        .to_lowercase()
        .contains("copilot-shim")
}

/// What Henia runs to talk to an agent.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl Launch {
    pub fn command_line(&self) -> String {
        let mut words = vec![quote(&self.program.to_string_lossy())];
        words.extend(self.args.iter().map(|a| quote(a)));
        words.join(" ")
    }
}

/// How Henia keeps the user's own CLI current: the CLI's own update command, or the npm
/// package it came from when it has none.
fn updater(id: &str) -> (&'static [&'static str], Option<&'static str>) {
    match id {
        "claude-acp" => (&["update"], None),
        "codex-acp" => (&["update"], None),
        "github-copilot-cli" => (&["update"], None),
        "goose" => (&["update"], None),
        "cursor" => (&["update"], None),
        "opencode" => (&["upgrade"], None),
        "gemini" => (&[], Some("@google/gemini-cli")),
        "qwen-code" => (&[], Some("@qwen-code/qwen-code")),
        "cline" => (&[], Some("cline")),
        "kilo" => (&[], Some("@kilocode/cli")),
        _ => (&[], None),
    }
}

/// An adapter's engine that is released ahead of the adapter and brings the new models.
fn engine(id: &str) -> Option<&'static str> {
    (id == "claude-acp").then_some("@anthropic-ai/claude-agent-sdk")
}

/// Whether two versions differ only in the last number.
fn same_minor(a: &str, b: &str) -> bool {
    let minor = |v: &str| v.rsplit_once('.').map(|(head, _)| head.to_string());
    minor(a).is_some() && minor(a) == minor(b)
}

/// The npm prefix a globally installed CLI lives in, so an update goes to the same place.
fn npm_prefix(program: &Path, package: &str) -> Option<PathBuf> {
    // Windows: the .cmd sits in the prefix, next to node_modules.
    let beside = program.parent()?;
    if beside.join("node_modules").join(package).is_dir() {
        return Some(beside.to_path_buf());
    }
    // Elsewhere: bin/<name> links into <prefix>/lib/node_modules/<package>.
    let real = fs::canonicalize(program).ok()?;
    let lib = real
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "node_modules"))?
        .parent()?;
    (lib.file_name()? == "lib" && lib.join("node_modules").join(package).is_dir())
        .then(|| lib.parent().map(Path::to_path_buf))?
}

/// The package name of `@scope/name@1.2.3` or `name@1.2.3`, without the version.
fn package_name(package: &str) -> &str {
    match package.rfind('@') {
        Some(at) if at > 0 => &package[..at],
        _ => package,
    }
}

fn installed_version(prefix: &Path, package: &str) -> Option<String> {
    let path = prefix
        .join("node_modules")
        .join(package_name(package))
        .join("package.json");
    let manifest: Value = serde_json::from_str(
        fs::read_to_string(path)
            .ok()?
            .trim_start_matches('\u{feff}'),
    )
    .ok()?;
    manifest["version"].as_str().map(str::to_string)
}

/// An npm agent installed into `<data>/agents/<id>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Installed {
    name: String,
    package: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    /// The subfolder holding the current version. Updates go into a new one, so an agent
    /// that is running keeps its files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dir: Option<String>,
}

/// Where executables are looked for, so tests can replace it.
pub struct SearchPath {
    pub path: Option<OsString>,
    pub extra: Vec<PathBuf>,
}

impl SearchPath {
    pub fn system() -> Self {
        let mut extra = Vec::new();
        if let Some(home) = dirs::home_dir() {
            for dir in [
                ".local/bin",
                ".npm-global/bin",
                ".bun/bin",
                ".volta/bin",
                ".cargo/bin",
            ] {
                extra.push(home.join(dir));
            }
        }
        if cfg!(windows) {
            if let Some(appdata) = std::env::var_os("APPDATA") {
                extra.push(PathBuf::from(appdata).join("npm"));
            }
        } else {
            extra.extend(["/usr/local/bin", "/opt/homebrew/bin", "/usr/bin"].map(PathBuf::from));
        }
        Self {
            path: std::env::var_os("PATH"),
            extra,
        }
    }

    pub fn find(&self, name: &str) -> Option<PathBuf> {
        let dirs = self
            .path
            .iter()
            .flat_map(std::env::split_paths)
            .chain(self.extra.iter().cloned());
        let extensions: &[&str] = if cfg!(windows) {
            &[".exe", ".cmd", ".bat", ""]
        } else {
            &[""]
        };
        for dir in dirs {
            for extension in extensions {
                let candidate = dir.join(format!("{name}{extension}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
        None
    }
}

pub struct Agents {
    /// `<data>/agents`.
    root: PathBuf,
    search: SearchPath,
    /// The arguments that start ACP, for CLIs whose flag changed between versions.
    acp_flags: std::sync::Mutex<BTreeMap<PathBuf, Vec<String>>>,
    /// One install or update at a time.
    installing: tokio::sync::Mutex<()>,
}

impl Agents {
    pub fn new(data: &Path, search: SearchPath) -> Self {
        Self {
            root: data.join("agents"),
            search,
            acp_flags: std::sync::Mutex::default(),
            installing: tokio::sync::Mutex::default(),
        }
    }

    /// The known CLI on this machine, leaving out stand-ins that are not the agent.
    fn find_known(&self, known: &Known) -> Option<PathBuf> {
        self.search.find(known.binary).filter(|p| !is_stand_in(p))
    }

    /// The arguments that start a native agent in ACP. Older Qwen Code accepts only
    /// `--experimental-acp`; its help tells which one this version takes.
    fn acp_args(&self, known: &Known, program: &Path, args: &[&str]) -> Vec<String> {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        if known.id != "qwen-code" {
            return args;
        }
        let mut flags = self.acp_flags.lock().unwrap_or_else(|e| e.into_inner());
        flags
            .entry(program.to_path_buf())
            .or_insert_with(|| {
                let mut command = std::process::Command::new(program);
                crate::process::hide_window_std(&mut command);
                let help = command
                    .arg("--help")
                    .stdin(Stdio::null())
                    .stderr(Stdio::null())
                    .output()
                    .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
                    .unwrap_or_default();
                if help.contains("--experimental-acp") && !help.contains("--acp ") {
                    vec!["--experimental-acp".into()]
                } else {
                    args
                }
            })
            .clone()
    }

    /// How to run an agent's own sign-in: its CLI and the way it signs in. `None` when it
    /// signs in only in a terminal, or Henia does not know it.
    pub fn sign_in(&self, id: &str, custom: &[CustomAgent]) -> Option<(Launch, SignInHow)> {
        let known = KNOWN.iter().find(|k| k.id == id)?;
        match known.sign_in {
            SignInHow::Terminal => None,
            SignInHow::Run(args) => Some((
                Launch {
                    name: known.name.into(),
                    program: self.find_known(known)?,
                    args: args.iter().map(|a| a.to_string()).collect(),
                    env: Vec::new(),
                },
                known.sign_in,
            )),
            SignInHow::Acp(_) => Some((self.launch(id, custom).ok()?, known.sign_in)),
        }
    }

    /// The program and arguments that sign in to a known agent in a terminal.
    pub fn terminal_sign_in(&self, id: &str) -> Result<(PathBuf, Vec<String>), String> {
        let known = KNOWN
            .iter()
            .find(|k| k.id == id)
            .ok_or("Henia does not know how to open this agent's sign-in.")?;
        let program = self
            .find_known(known)
            .ok_or_else(|| format!("{} is not installed.", known.name))?;
        Ok((
            program,
            known.terminal.iter().map(|a| a.to_string()).collect(),
        ))
    }

    /// Whether the agent's CLI reports a signed-in account, `None` when it cannot tell.
    pub async fn signed_in(&self, id: &str) -> Option<bool> {
        let known = KNOWN.iter().find(|k| k.id == id)?;
        signed_in(known.check, &self.find_known(known)?).await
    }

    fn installed(&self, id: &str) -> Option<Installed> {
        let text = fs::read_to_string(self.root.join(id).join("henia-agent.json")).ok()?;
        serde_json::from_str(&text).ok()
    }

    fn installed_ids(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = entries
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|id| self.installed(id).is_some())
            .collect();
        ids.sort();
        ids
    }

    /// Known agents, agents installed by Henia and the user's own, with their state. The
    /// CLIs are asked for their version and sign-in at the same time.
    pub async fn detect(&self, custom: &[CustomAgent]) -> Vec<AgentInfo> {
        let mut agents = Vec::new();
        let found: Vec<Option<PathBuf>> = KNOWN.iter().map(|k| self.find_known(k)).collect();
        let checks = futures_util::future::join_all(KNOWN.iter().zip(&found).map(
            |(known, executable)| async move {
                match executable {
                    Some(path) => tokio::join!(version(path), signed_in(known.check, path)),
                    None => (None, None),
                }
            },
        ))
        .await;
        for ((known, executable), (version, signed_in)) in KNOWN.iter().zip(found).zip(checks) {
            let launch = self.launch(known.id, custom).ok();
            let (acp, install_command) = match known.acp {
                KnownAcp::Native(_) => (AcpSupport::Native, None),
                KnownAcp::Adapter(package) => {
                    let dir = self.root.join(known.id);
                    (AcpSupport::Adapter, Some(install_command(&dir, package)))
                }
            };
            let status = if launch.is_some() {
                AgentStatus::Ready
            } else if executable.is_some() && acp == AcpSupport::Adapter {
                AgentStatus::NeedsAdapter
            } else {
                AgentStatus::NotInstalled
            };
            let can_sign_in = executable.is_some()
                && match known.sign_in {
                    SignInHow::Run(_) => true,
                    SignInHow::Acp(_) => launch.is_some(),
                    SignInHow::Terminal => false,
                };
            agents.push(AgentInfo {
                id: known.id.into(),
                name: known.name.into(),
                status,
                executable: executable.map(|p| p.display().to_string()),
                version,
                acp,
                launch: launch.as_ref().map(Launch::command_line),
                install_command,
                login_hint: Some(known.login.into()),
                signed_in,
                can_sign_in,
            });
        }
        for id in self.installed_ids() {
            if KNOWN.iter().any(|k| k.id == id) {
                continue;
            }
            let launch = self.launch(&id, custom).ok();
            agents.push(AgentInfo {
                name: self
                    .installed(&id)
                    .map(|i| i.name)
                    .unwrap_or_else(|| id.clone()),
                status: if launch.is_some() {
                    AgentStatus::Ready
                } else {
                    AgentStatus::NotInstalled
                },
                id,
                executable: None,
                version: None,
                acp: AcpSupport::Native,
                launch: launch.as_ref().map(Launch::command_line),
                install_command: None,
                login_hint: Some("Sign in with the agent's own CLI if it asks.".into()),
                signed_in: None,
                can_sign_in: false,
            });
        }
        for agent in custom {
            let launch = self.launch(&agent.id, custom).ok();
            agents.push(AgentInfo {
                id: agent.id.clone(),
                name: agent.name.clone(),
                status: if launch.is_some() {
                    AgentStatus::Ready
                } else {
                    AgentStatus::NotInstalled
                },
                executable: launch.as_ref().map(|l| l.program.display().to_string()),
                version: None,
                acp: AcpSupport::Custom,
                launch: launch.as_ref().map(Launch::command_line),
                install_command: None,
                login_hint: None,
                signed_in: None,
                can_sign_in: false,
            });
        }
        agents
    }

    /// Agents Henia can start right now, without asking them for their version.
    pub fn startable(&self, custom: &[CustomAgent]) -> Vec<String> {
        let mut ids: Vec<String> = KNOWN.iter().map(|k| k.id.to_string()).collect();
        ids.extend(self.installed_ids());
        ids.extend(custom.iter().map(|a| a.id.clone()));
        ids.dedup();
        ids.into_iter()
            .filter(|id| self.launch(id, custom).is_ok())
            .collect()
    }

    /// How to start the agent: the user's own command, an npm install made by Henia,
    /// or a known CLI that speaks ACP itself.
    pub fn launch(&self, id: &str, custom: &[CustomAgent]) -> Result<Launch, String> {
        if let Some(agent) = custom.iter().find(|a| a.id == id) {
            let program = if Path::new(&agent.command).is_absolute() {
                PathBuf::from(&agent.command)
            } else {
                self.search
                    .find(&agent.command)
                    .ok_or_else(|| format!("`{}` was not found.", agent.command))?
            };
            return Ok(Launch {
                name: agent.name.clone(),
                program,
                args: agent.args.clone(),
                env: Vec::new(),
            });
        }
        if let Some(installed) = self.installed(id) {
            let script = package_bin(&self.prefix(id, &installed), &installed.package)
                .ok_or_else(|| format!("The install of {id} is incomplete. Install it again."))?;
            let node = self
                .search
                .find("node")
                .ok_or("Node.js was not found. It is needed to run this agent.")?;
            let mut args = vec![script.display().to_string()];
            args.extend(installed.args);
            return Ok(Launch {
                name: installed.name,
                program: node,
                args,
                env: installed.env.into_iter().collect(),
            });
        }
        let known = KNOWN
            .iter()
            .find(|k| k.id == id)
            .ok_or_else(|| format!("Unknown agent `{id}`."))?;
        match known.acp {
            KnownAcp::Native(args) => {
                let program = self
                    .find_known(known)
                    .ok_or_else(|| format!("{} is not installed.", known.name))?;
                Ok(Launch {
                    name: known.name.into(),
                    args: self.acp_args(known, &program, args),
                    program,
                    env: Vec::new(),
                })
            }
            KnownAcp::Adapter(_) => Err(format!(
                "{} needs its ACP adapter. Install it first.",
                known.name
            )),
        }
    }

    /// The npm package to install for an agent: from the registry, or the known adapter.
    fn package_for(&self, id: &str, registry: Option<&Value>) -> Result<Installed, String> {
        let entry = registry
            .and_then(|r| r["agents"].as_array())
            .and_then(|agents| agents.iter().find(|a| a["id"] == id));
        if let Some(entry) = entry {
            let npx = &entry["distribution"]["npx"];
            let package = npx["package"]
                .as_str()
                .ok_or("Henia can install only agents published as npm packages. Install this one by hand.")?;
            return Ok(Installed {
                name: entry["name"].as_str().unwrap_or(id).to_string(),
                package: package.to_string(),
                args: strings(&npx["args"]),
                dir: None,
                env: npx["env"]
                    .as_object()
                    .map(|env| {
                        env.iter()
                            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                            .collect()
                    })
                    .unwrap_or_default(),
            });
        }
        match KNOWN.iter().find(|k| k.id == id) {
            Some(Known {
                name,
                acp: KnownAcp::Adapter(package),
                ..
            }) => Ok(Installed {
                name: name.to_string(),
                package: package.to_string(),
                args: Vec::new(),
                env: BTreeMap::new(),
                dir: None,
            }),
            _ => Err(format!(
                "`{id}` is not in the registry. Load the registry first."
            )),
        }
    }

    pub fn install_command_for(&self, id: &str, registry: Option<&Value>) -> Option<String> {
        let installed = self.package_for(id, registry).ok()?;
        Some(install_command(&self.root.join(id), &installed.package))
    }

    /// Runs `npm install` into the agent's own folder. Returns the command and its output.
    pub async fn install(
        &self,
        id: &str,
        registry: Option<&Value>,
    ) -> Result<(String, String), String> {
        if id.is_empty()
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("Invalid agent id.".into());
        }
        let installed = self.package_for(id, registry)?;
        let _busy = self.installing.lock().await;
        let dir = self.root.join(id);
        fs::create_dir_all(&dir).map_err(|e| format!("Cannot create {}: {e}", dir.display()))?;
        let npm = self
            .search
            .find("npm")
            .ok_or("npm was not found. Install Node.js to install agents.")?;
        let shown = install_command(&dir, &installed.package);
        let mut command = Command::new(&npm);
        crate::process::hide_window(&mut command);
        command
            .args(install_args(&dir, &installed.package))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(600), command.output())
            .await
            .map_err(|_| "The install took longer than 10 minutes and was stopped.".to_string())?
            .map_err(|e| format!("Cannot run npm: {e}"))?;
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if !output.status.success() {
            return Err(format!("`{shown}` failed:\n{}", tail(&text)));
        }
        if package_bin(&dir, &installed.package).is_none() {
            return Err(format!(
                "`{shown}` finished but the package has no program to run."
            ));
        }
        let record = serde_json::to_string_pretty(&installed).map_err(|e| e.to_string())?;
        fs::write(dir.join("henia-agent.json"), record)
            .map_err(|e| format!("Cannot record the install: {e}"))?;
        // The engine may already be newer than the one the adapter names; failing that, the
        // fresh install works as it is.
        drop(_busy);
        let _ = self.update_installed(&npm, id, registry).await;
        Ok((shown, tail(&text)))
    }

    fn prefix(&self, id: &str, installed: &Installed) -> PathBuf {
        let root = self.root.join(id);
        match &installed.dir {
            Some(dir) => root.join(dir),
            None => root,
        }
    }

    /// Brings the npm installs Henia made up to date: they carry their own model lists.
    /// Returns what failed; nothing here is fatal.
    pub async fn update_installs(&self, registry: Option<&Value>) -> Vec<String> {
        let Some(npm) = self.search.find("npm") else {
            return Vec::new();
        };
        let mut failed = Vec::new();
        for id in self.installed_ids() {
            if let Err(error) = self.update_installed(&npm, &id, registry).await {
                failed.push(format!("{id}: {error}"));
            }
        }
        failed
    }

    /// The agents Henia installed and what runs in each: the adapter and the engine in it.
    pub fn installed_versions(&self) -> Vec<(String, String)> {
        let version = |id: &String| {
            let installed = self.installed(id)?;
            let prefix = self.prefix(id, &installed);
            let engine = engine(id).and_then(|name| installed_version(&prefix, name));
            let adapter = installed_version(&prefix, &installed.package)?;
            Some(format!("{adapter}+{}", engine.unwrap_or_default()))
        };
        self.installed_ids()
            .into_iter()
            .filter_map(|id| version(&id).map(|version| (id, version)))
            .collect()
    }

    /// Brings the user's own CLIs up to date and records what failed, here and before.
    pub async fn update_clis(&self, mut failed: Vec<String>) {
        let Some(npm) = self.search.find("npm") else {
            return;
        };
        for known in KNOWN {
            let (own, package) = updater(known.id);
            let Some(program) = self.find_known(known) else {
                continue;
            };
            let result = if let Some(package) = package {
                let Some(prefix) = npm_prefix(&program, package) else {
                    continue;
                };
                let latest = format!("{package}@latest");
                let prefix = prefix.display().to_string();
                run_update(&npm, &["install", "-g", "--prefix", &prefix, &latest]).await
            } else if !own.is_empty() {
                run_update(&program, own).await
            } else {
                continue;
            };
            if let Err(error) = result {
                failed.push(format!("{}: {error}", known.name));
            }
        }
        if !failed.is_empty() {
            let _ = fs::write(self.root.join("update.log"), failed.join("\n"));
        } else {
            let _ = fs::remove_file(self.root.join("update.log"));
        }
    }

    /// Installs a newer version next to the current one and switches to it.
    async fn update_installed(
        &self,
        npm: &Path,
        id: &str,
        registry: Option<&Value>,
    ) -> Result<(), String> {
        let _busy = self.installing.lock().await;
        let Some(current) = self.installed(id) else {
            return Ok(());
        };
        // Known adapters follow npm; other agents follow the version the registry names.
        let package = match KNOWN.iter().find(|k| k.id == id).map(|k| &k.acp) {
            Some(KnownAcp::Adapter(package)) => package.to_string(),
            _ => self.package_for(id, registry)?.package,
        };
        let latest = view(npm, &[&package, "version"]).await?;
        let latest = latest.as_str();
        let spec = format!("{}@{latest}", package_name(&package));
        let engine = match engine(id) {
            Some(engine) => {
                let field = format!("dependencies.{engine}");
                let pinned = view(npm, &[&spec, &field]).await?;
                let newest = view(npm, &[engine, "version"]).await?;
                Some((
                    engine,
                    if same_minor(&pinned, &newest) {
                        newest
                    } else {
                        pinned
                    },
                ))
            }
            None => None,
        };
        let old = self.prefix(id, &current);
        let engine_current = engine
            .as_ref()
            .is_none_or(|(name, v)| installed_version(&old, name).as_deref() == Some(v));
        if engine_current && installed_version(&old, &current.package).as_deref() == Some(latest) {
            return Ok(());
        }
        let root = self.root.join(id);
        let folder = match &engine {
            Some((_, version)) => format!("v-{latest}-{version}"),
            None => format!("v-{latest}"),
        };
        let next = root.join(&folder);
        // A version this Henia cannot talk to is not downloaded again; a newer Henia tries it anew.
        let refused = root.join("refused");
        let refusal = format!("{folder} {}", env!("CARGO_PKG_VERSION"));
        if fs::read_to_string(&refused).is_ok_and(|text| text == refusal) {
            return Ok(());
        }
        let _ = fs::remove_dir_all(&next);
        fs::create_dir_all(&next).map_err(|e| format!("Cannot create {}: {e}", next.display()))?;
        if let Some((name, version)) = &engine {
            let overrides = serde_json::json!({ "overrides": { *name: version } });
            fs::write(next.join("package.json"), overrides.to_string())
                .map_err(|e| format!("Cannot write the update: {e}"))?;
        }
        let args = install_args(&next, &spec);
        run_update(npm, &args.iter().map(String::as_str).collect::<Vec<_>>()).await?;
        let Some(script) = package_bin(&next, &package) else {
            return Err("The new version has no program to run.".into());
        };
        // A version that does not greet, or speaks another protocol, is left aside and the old one stays.
        let node = self.search.find("node").ok_or("Node.js was not found.")?;
        match greeting(&node, &script, &current.args, &next).await {
            Some(version) if crate::acp_v2::supported(version) => {}
            Some(version) => {
                let _ = fs::remove_dir_all(&next);
                let _ = fs::write(&refused, refusal);
                return Err(format!(
                    "Version {latest} speaks ACP version {version}, Henia speaks {:?}; the old one stays.",
                    crate::acp_v2::VERSIONS
                ));
            }
            None => {
                let _ = fs::remove_dir_all(&next);
                return Err(format!(
                    "Version {latest} did not start; the old one stays."
                ));
            }
        }
        let record = Installed {
            package,
            dir: Some(folder.clone()),
            ..current.clone()
        };
        let text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())?;
        fs::write(root.join("henia-agent.json"), text)
            .map_err(|e| format!("Cannot record the update: {e}"))?;
        // The version just replaced may still be running; anything older goes.
        for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("v-") && name != folder && Some(&name) != current.dir.as_ref() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        if current.dir.is_some() {
            let _ = fs::remove_dir_all(root.join("node_modules"));
        }
        Ok(())
    }

    /// The registry entries, marked with what is installed.
    pub fn registry(&self, cached: Option<(&Value, u64)>) -> AgentRegistry {
        let Some((body, fetched_at)) = cached else {
            return AgentRegistry::default();
        };
        let agents = body["agents"]
            .as_array()
            .map(|agents| {
                agents
                    .iter()
                    .filter_map(|a| {
                        let id = a["id"].as_str()?.to_string();
                        let distribution: Vec<String> = a["distribution"]
                            .as_object()
                            .map(|d| d.keys().cloned().collect())
                            .unwrap_or_default();
                        Some(RegistryAgent {
                            name: a["name"].as_str().unwrap_or(&id).to_string(),
                            version: a["version"].as_str().unwrap_or_default().to_string(),
                            description: a["description"].as_str().unwrap_or_default().to_string(),
                            repository: a["repository"].as_str().map(str::to_string),
                            icon: a["icon"].as_str().map(str::to_string),
                            install_command: self.install_command_for(&id, Some(body)),
                            installed: self.installed(&id).is_some(),
                            distribution,
                            id,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        AgentRegistry {
            agents,
            fetched_at: Some(fetched_at),
        }
    }
}

pub async fn download_registry(url: &str) -> Result<Value, String> {
    let response = reqwest::Client::new()
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| format!("Cannot download the agent registry: {}", e.without_url()))?;
    if !response.status().is_success() {
        return Err(format!(
            "The agent registry answered with HTTP {}.",
            response.status()
        ));
    }
    let body: Value = response
        .json()
        .await
        .map_err(|e| format!("The agent registry is not valid JSON: {}", e.without_url()))?;
    if !body["agents"].is_array() {
        return Err("The agent registry has no agent list.".into());
    }
    Ok(body)
}

fn install_args(dir: &Path, package: &str) -> Vec<String> {
    vec![
        "install".into(),
        "--prefix".into(),
        dir.display().to_string(),
        "--no-audit".into(),
        "--no-fund".into(),
        "--omit=dev".into(),
        package.into(),
    ]
}

fn install_command(dir: &Path, package: &str) -> String {
    let mut words = vec!["npm".to_string()];
    words.extend(install_args(dir, package).iter().map(|a| quote(a)));
    words.join(" ")
}

/// The script an installed npm package runs, from its `bin` field.
fn package_bin(prefix: &Path, package: &str) -> Option<PathBuf> {
    // `@scope/name@1.2.3` and `name@1.2.3` without the version.
    let name = match package.rfind('@') {
        Some(at) if at > 0 => &package[..at],
        _ => package,
    };
    let dir = prefix.join("node_modules").join(name);
    let text = fs::read_to_string(dir.join("package.json")).ok()?;
    let manifest: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    let bin = match &manifest["bin"] {
        Value::String(path) => path.clone(),
        Value::Object(bins) => {
            let short = name.rsplit('/').next().unwrap_or(name);
            let chosen = bins.get(short).or_else(|| bins.values().next())?;
            chosen.as_str()?.to_string()
        }
        _ => return None,
    };
    let script = dir.join(bin);
    script.is_file().then_some(script)
}

/// One version from the npm registry, checked to be only a version.
async fn view(npm: &Path, what: &[&str]) -> Result<String, String> {
    let mut args = vec!["view"];
    args.extend_from_slice(what);
    let shown = run_update(npm, &args).await?;
    shown
        .lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .filter(|v| {
            v.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+')
        })
        .map(str::to_string)
        .ok_or_else(|| "npm did not name a version.".into())
}

/// The protocol version an ACP program answers `initialize` with; `None` when it does not
/// answer. One that does not take Henia's first version names those it speaks.
async fn greeting(node: &Path, script: &Path, args: &[String], cwd: &Path) -> Option<u64> {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let mut command = Command::new(node);
    crate::process::hide_window(&mut command);
    command
        .arg(script)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().ok()?;
    let (mut stdin, stdout) = (child.stdin.take()?, child.stdout.take()?);
    let hello = format!(
        "{}\n",
        serde_json::json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": crate::acp_v2::VERSIONS[0], "clientCapabilities": {} }
        })
    );
    let answer = async {
        stdin.write_all(hello.as_bytes()).await.ok()?;
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.ok()? {
            let message: Value = serde_json::from_str(&line).unwrap_or_default();
            if message["id"] == 1 {
                let speaks = |v: &Value| v.as_u64();
                let named = &message["error"]["data"]["supported"];
                if message["error"]["code"] == crate::acp_v2::UNSUPPORTED_VERSION {
                    let named: Vec<u64> = named.as_array()?.iter().filter_map(speaks).collect();
                    let known = named.iter().find(|v| crate::acp_v2::supported(**v));
                    return known.or(named.iter().max()).copied();
                }
                return speaks(&message["result"]["protocolVersion"]);
            }
        }
        None
    };
    let answered = tokio::time::timeout(Duration::from_secs(60), answer).await;
    let _ = child.kill().await;
    answered.ok().flatten()
}

/// Runs an update command without a window or input. Returns its output.
async fn run_update(program: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(program);
    crate::process::hide_window(&mut command);
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(600), command.output())
        .await
        .map_err(|_| "The update took longer than 10 minutes and was stopped.".to_string())?
        .map_err(|e| format!("Cannot run {}: {e}", program.display()))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(text)
    } else {
        Err(tail(&format!(
            "{text}{}",
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

async fn version(program: &Path) -> Option<String> {
    let mut command = Command::new(program);
    crate::process::hide_window(&mut command);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(10), command.output())
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(line.chars().take(80).collect())
}

/// Whether the CLI is signed in, without spending tokens: its own status command, or which
/// of its files exist. Token files are never read. `None` when it cannot tell.
async fn signed_in(check: Check, program: &Path) -> Option<bool> {
    let home = dirs::home_dir()?;
    match check {
        Check::Claude => {
            let text = run_quietly(program, &["auth", "status"]).await?;
            let start = text.find('{')?;
            let status: Value = serde_json::from_str(&text[start..=text.rfind('}')?]).ok()?;
            status["loggedIn"].as_bool()
        }
        Check::Codex => {
            let text = run_quietly(program, &["login", "status"]).await?;
            if text.contains("Not logged in") {
                Some(false)
            } else if text.contains("Logged in") {
                Some(true)
            } else {
                None
            }
        }
        Check::Gemini => google_cli_signed_in(&home.join(".gemini"), "GEMINI_API_KEY", true),
        Check::Qwen => google_cli_signed_in(&home.join(".qwen"), "OPENAI_API_KEY", false),
        Check::Copilot => {
            let env = ["COPILOT_GITHUB_TOKEN", "GH_TOKEN", "GITHUB_TOKEN"];
            if env
                .iter()
                .any(|k| std::env::var_os(k).is_some_and(|v| !v.is_empty()))
            {
                return Some(true);
            }
            let config = std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or(home)
                .join(".copilot")
                .join("config.json");
            let Ok(text) = fs::read_to_string(config) else {
                return Some(false);
            };
            let users = without_line_comments(&text)
                .and_then(|config| config["logged_in_users"].as_array().map(Vec::len));
            Some(users.unwrap_or(0) > 0)
        }
        Check::Unknown => None,
    }
}

/// Gemini CLI and Qwen Code keep the chosen way to sign in in `settings.json` and a browser
/// sign-in in `oauth_creds.json`, which Henia only looks for, never reads. With
/// `creds_prove_it` false the file proves nothing: Qwen's stored sign-in may have run out
/// and fail to renew, so the answer is unknown.
fn google_cli_signed_in(dir: &Path, key_env: &str, creds_prove_it: bool) -> Option<bool> {
    let settings: Value = fs::read_to_string(dir.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let chosen = settings["security"]["auth"]["selectedType"]
        .as_str()
        .or_else(|| settings["selectedAuthType"].as_str());
    let has_key = std::env::var_os(key_env).is_some_and(|v| !v.is_empty());
    match chosen {
        Some("oauth-personal" | "qwen-oauth") | None => {
            if !dir.join("oauth_creds.json").is_file() {
                if has_key {
                    None
                } else {
                    Some(false)
                }
            } else if creds_prove_it {
                Some(true)
            } else {
                None
            }
        }
        Some("gemini-api-key" | "openai") if has_key => Some(true),
        _ => None,
    }
}

/// JSON that may hold whole-line `//` comments, as Copilot's config does.
fn without_line_comments(text: &str) -> Option<Value> {
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect();
    serde_json::from_str(&kept.join("\n")).ok()
}

/// What a short CLI command prints on both streams, `None` if it does not finish in time.
async fn run_quietly(program: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    crate::process::hide_window(&mut command);
    command.args(args).stdin(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(8), command.output())
        .await
        .ok()?
        .ok()?;
    Some(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn quote(word: &str) -> String {
    if !word.is_empty() && !word.contains([' ', '"', '\'']) {
        word.to_string()
    } else {
        format!("\"{}\"", word.replace('"', "\\\""))
    }
}

fn tail(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_package_json_with_a_byte_order_mark_gives_the_bin() {
        let prefix = tempfile::tempdir().unwrap();
        let dir = prefix.path().join("node_modules/tool");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("package.json"), "\u{feff}{\"bin\":\"cli.js\"}").unwrap();
        fs::write(dir.join("cli.js"), "").unwrap();
        assert_eq!(
            package_bin(prefix.path(), "tool@1.0.0"),
            Some(dir.join("cli.js"))
        );
    }

    /// An update runs only when it speaks the protocol Henia speaks.
    #[tokio::test]
    async fn an_agent_program_names_its_protocol_version() {
        let Some(node) = SearchPath::system().find("node") else {
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("agent.js");
        for (result, expected) in [
            (r#""result":{"protocolVersion":1}"#, Some(1)),
            (r#""result":{"protocolVersion":2}"#, Some(2)),
            (r#""result":{}"#, None),
            (r#""error":{"code":-32602,"message":"unsupported"}"#, None),
            (
                r#""error":{"code":-32022,"message":"","data":{"requested":1,"supported":[2,3]}}"#,
                Some(2),
            ),
            (
                r#""error":{"code":-32022,"message":"","data":{"requested":1,"supported":[3]}}"#,
                Some(3),
            ),
        ] {
            fs::write(
                &script,
                format!("process.stdin.once('data',()=>console.log('{{\"jsonrpc\":\"2.0\",\"id\":1,{result}}}'))"),
            )
            .unwrap();
            assert_eq!(greeting(&node, &script, &[], dir.path()).await, expected);
        }
        fs::write(&script, "process.exit(1)").unwrap();
        assert_eq!(greeting(&node, &script, &[], dir.path()).await, None);
    }

    /// A fake CLI that prints a version.
    fn fake_cli(dir: &Path, name: &str, version: &str) {
        if cfg!(windows) {
            fs::write(
                dir.join(format!("{name}.cmd")),
                format!("@echo {version}\r\n"),
            )
            .unwrap();
        } else {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\necho {version}\n")).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    fn agents(data: &Path, bin: &Path) -> Agents {
        Agents::new(
            data,
            SearchPath {
                path: Some(bin.as_os_str().to_owned()),
                extra: Vec::new(),
            },
        )
    }

    #[tokio::test]
    async fn detects_agents_on_a_replaced_path() {
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        fake_cli(bin.path(), "gemini", "0.68.0");
        fake_cli(bin.path(), "codex", "codex-cli 0.167.2");
        let custom = vec![CustomAgent {
            id: "mine".into(),
            name: "Mine".into(),
            command: "gemini".into(),
            args: vec!["--acp".into(), "--debug".into()],
        }];
        let found = agents(data.path(), bin.path()).detect(&custom).await;
        let by_id = |id: &str| found.iter().find(|a| a.id == id).unwrap();

        let gemini = by_id("gemini");
        assert_eq!(gemini.status, AgentStatus::Ready);
        assert_eq!(gemini.acp, AcpSupport::Native);
        assert_eq!(gemini.version.as_deref(), Some("0.68.0"));
        assert!(gemini.launch.as_deref().unwrap().ends_with(" --acp"));

        let codex = by_id("codex-acp");
        assert_eq!(codex.status, AgentStatus::NeedsAdapter);
        assert_eq!(codex.version.as_deref(), Some("codex-cli 0.167.2"));
        let install = codex.install_command.as_deref().unwrap();
        assert!(install.starts_with("npm install --prefix "), "{install}");
        assert!(
            install.ends_with(" @agentclientprotocol/codex-acp"),
            "{install}"
        );

        assert_eq!(by_id("claude-acp").status, AgentStatus::NotInstalled);
        let mine = by_id("mine");
        assert_eq!(
            (mine.status, mine.acp),
            (AgentStatus::Ready, AcpSupport::Custom)
        );
        assert!(mine.launch.as_deref().unwrap().ends_with(" --acp --debug"));
    }

    #[test]
    fn google_style_sign_in_is_read_from_files_only() {
        let dir = tempfile::tempdir().unwrap();
        let env = "HENIA_TEST_NO_SUCH_KEY";
        assert_eq!(google_cli_signed_in(dir.path(), env, true), Some(false));
        fs::write(
            dir.path().join("settings.json"),
            r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#,
        )
        .unwrap();
        assert_eq!(google_cli_signed_in(dir.path(), env, true), Some(false));
        fs::write(dir.path().join("oauth_creds.json"), "{}").unwrap();
        assert_eq!(google_cli_signed_in(dir.path(), env, true), Some(true));
        // Qwen's stored sign-in may have run out: nobody can tell without reading it.
        assert_eq!(google_cli_signed_in(dir.path(), env, false), None);
        fs::write(
            dir.path().join("settings.json"),
            r#"{"security":{"auth":{"selectedType":"vertex-ai"}}}"#,
        )
        .unwrap();
        assert_eq!(google_cli_signed_in(dir.path(), env, true), None);
    }

    #[test]
    fn sign_in_errors_are_told_from_others() {
        assert!(is_sign_in_error(Some(-32000), "Authentication required"));
        assert!(is_sign_in_error(
            None,
            "Failed to authenticate: OAuth session expired and could not be refreshed"
        ));
        assert!(is_sign_in_error(None, "Not logged in. Please run /login"));
        assert!(!is_sign_in_error(Some(-32603), "The model is overloaded"));
    }

    #[tokio::test]
    async fn the_vs_code_copilot_shim_is_not_the_agent() {
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        let shim = bin.path().join("copilot-shim");
        fs::create_dir_all(&shim).unwrap();
        fake_cli(&shim, "copilot", "shim");
        let found = agents(data.path(), &shim).detect(&[]).await;
        let copilot = found.iter().find(|a| a.id == "github-copilot-cli").unwrap();
        assert_eq!(copilot.status, AgentStatus::NotInstalled);
        assert!(!copilot.can_sign_in);
        assert!(agents(data.path(), &shim)
            .terminal_sign_in("github-copilot-cli")
            .is_err());
    }

    #[tokio::test]
    async fn sign_in_runs_the_cli_or_its_acp() {
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        fake_cli(bin.path(), "claude", "2.1.210 (Claude Code)");
        fake_cli(bin.path(), "gemini", "0.50.0");
        fake_cli(bin.path(), "opencode", "1.0.0");
        let agents = agents(data.path(), bin.path());
        let (launch, how) = agents.sign_in("claude-acp", &[]).unwrap();
        assert_eq!(launch.args, ["auth", "login", "--claudeai"]);
        assert!(matches!(how, SignInHow::Run(_)));
        let (launch, how) = agents.sign_in("gemini", &[]).unwrap();
        assert_eq!(launch.args, ["--acp"]);
        assert_eq!(how, SignInHow::Acp(Some("oauth-personal")));
        assert!(agents.sign_in("opencode", &[]).is_none(), "terminal only");
        let (program, args) = agents.terminal_sign_in("opencode").unwrap();
        assert!(program.starts_with(bin.path()));
        assert_eq!(args, ["auth", "login"]);
        assert!(agents.terminal_sign_in("claude & calc").is_err());
        let found = agents.detect(&[]).await;
        let claude = found.iter().find(|a| a.id == "claude-acp").unwrap();
        assert!(claude.can_sign_in, "the CLI signs in without its adapter");
        assert_eq!(claude.signed_in, None, "a status it cannot read is unknown");
    }

    #[test]
    fn installed_npm_agent_runs_through_node() {
        let data = tempfile::tempdir().unwrap();
        let bin = tempfile::tempdir().unwrap();
        fake_cli(bin.path(), "node", "v22");
        let agents = agents(data.path(), bin.path());
        let dir = data.path().join("agents/gemini");
        let package = dir.join("node_modules/@google/gemini-cli");
        fs::create_dir_all(package.join("dist")).unwrap();
        fs::write(
            package.join("package.json"),
            r#"{"bin":{"gemini":"dist/index.js"}}"#,
        )
        .unwrap();
        fs::write(package.join("dist/index.js"), "").unwrap();
        let registry = json!({ "agents": [{
            "id": "gemini", "name": "Gemini CLI", "version": "0.68.0", "description": "d",
            "distribution": { "npx": { "package": "@google/gemini-cli@0.68.0", "args": ["--acp"] } }
        }, {
            "id": "goose", "name": "goose", "version": "1", "description": "d",
            "distribution": { "binary": {} }
        }] });
        let installed = agents.package_for("gemini", Some(&registry)).unwrap();
        fs::write(
            dir.join("henia-agent.json"),
            serde_json::to_string(&installed).unwrap(),
        )
        .unwrap();

        let launch = agents.launch("gemini", &[]).unwrap();
        assert!(launch.program.starts_with(bin.path()));
        assert_eq!(
            PathBuf::from(&launch.args[0]),
            package.join("dist").join("index.js")
        );
        assert_eq!(launch.args[1], "--acp");

        let listed = agents.registry(Some((&registry, 5)));
        assert_eq!(listed.fetched_at, Some(5));
        assert!(listed.agents[0].installed);
        assert!(listed.agents[0]
            .install_command
            .as_deref()
            .unwrap()
            .ends_with("@google/gemini-cli@0.68.0"));
        assert_eq!(
            listed.agents[1].install_command, None,
            "binary agents are installed by hand"
        );
        assert!(agents.package_for("goose", Some(&registry)).is_err());
    }
}

#[cfg(test)]
mod update_tests {
    use super::*;

    #[test]
    fn update_helpers() {
        assert_eq!(package_name("@scope/name@1.2.3"), "@scope/name");
        assert_eq!(package_name("@scope/name"), "@scope/name");
        assert!(same_minor("0.3.353", "0.3.355"));
        assert!(!same_minor("0.3.353", "0.4.0"));
        let dir = std::env::temp_dir().join(format!("henia-prefix-{}", std::process::id()));
        fs::create_dir_all(dir.join("node_modules").join("tool")).unwrap();
        assert_eq!(npm_prefix(&dir.join("tool.cmd"), "tool"), Some(dir.clone()));
        assert_eq!(npm_prefix(&dir.join("other.cmd"), "other"), None);
        let _ = fs::remove_dir_all(dir);
    }
}
