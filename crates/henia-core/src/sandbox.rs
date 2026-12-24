//! The isolation of commands by the operating system: they read everything and write only
//! to the project, its git folder, the session's temporary folder, the caches of build tools
//! and the folders the user added. Off unless the user turns it on, for everything or for
//! one project. How it is done is in the `henia-sandbox` crate.
//!
//! Everything a session starts goes through [`Sandbox::command`] before it is spawned: the
//! shell tool, its background commands, the terminals of ACP agents, hooks, the checks of
//! the done gate, of attempts and of the merge queue, and the app opened to look at. External
//! agents run commands inside their own process tree, see [`Sandbox::launch`].
//!
//! Not covered: Henia itself (its file tools and its git, under the permissions), the
//! user's MCP servers, the browser, sign-ins and the terminal the user types in.
//!
//! Whatever cannot be put in place is an error, and the command does not run.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use henia_protocol::{SandboxCoverage, SandboxEngine, SandboxMethod, SandboxSettings, SandboxView};
use henia_sandbox::{Level, Method, Policy};
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::agents::Launch;
use crate::app::Shared;
use crate::lock;
use crate::store::Store;

const SETTINGS: &str = "sandbox";
/// Windows: the folders that carry a low label now.
const LABELLED: &str = "sandbox_labelled";
/// In the data folder: the caches of build tools and the private copy of Git's shell.
pub(crate) const FOLDER: &str = "sandbox";

/// Ends the output of a command that seems to have failed on the isolation.
const NOTE: &str = "[Henia: the isolation of commands is on. They can write only to the project, \
     its git folder, the folder in HENIA_TMP and the folders the user allowed. If this command \
     needs another folder, tell the user which one: it is added in Settings, Command isolation.]";

// --- Settings ----------------------------------------------------------------------------

fn key(project: Option<&str>) -> String {
    match project {
        Some(project) => format!("{SETTINGS}:{project}"),
        None => SETTINGS.into(),
    }
}

fn origin(project: &str) -> String {
    crate::workspace::origin_of(project).unwrap_or_else(|| project.to_string())
}

/// The project's own settings, else the global ones. The flag tells whether they are the
/// project's own. An isolated copy has the settings of its project.
pub fn settings(store: &Store, project: Option<&str>) -> Result<(SandboxSettings, bool), String> {
    if let Some(project) = project {
        if let Some(own) = store.json_setting(&key(Some(&origin(project))))? {
            return Ok((own, true));
        }
    }
    Ok((store.json_setting(&key(None))?.unwrap_or_default(), false))
}

pub(crate) fn save(
    shared: &Shared,
    project: Option<&str>,
    settings: Option<SandboxSettings>,
) -> Result<(), String> {
    let project = project.map(origin);
    let key = key(project.as_deref());
    let Some(settings) = settings else {
        return shared.store.set_setting(&key, None);
    };
    if settings.enabled {
        let support = henia_sandbox::support();
        support.method.clone()?;
        if settings.block_network && !support.network {
            return Err("The network of commands cannot be cut on this computer.".into());
        }
    }
    for folder in &settings.folders {
        let path = Path::new(folder);
        if !path.is_absolute() || !path.is_dir() {
            return Err(format!("There is no folder {folder}."));
        }
        allowed(path, &shared.data_dir)?;
    }
    shared.store.set_json_setting(&key, &settings)
}

pub fn view(store: &Store, project: Option<&str>) -> Result<SandboxView, String> {
    let (settings, project_specific) = settings(store, project)?;
    let support = henia_sandbox::support();
    let method = support.method.as_ref().ok().map(|method| match method {
        Method::LowIntegrity => SandboxMethod::LowIntegrity,
        Method::Landlock => SandboxMethod::Landlock,
        Method::Bubblewrap => SandboxMethod::Bubblewrap,
        Method::Seatbelt => SandboxMethod::Seatbelt,
    });
    let agent = |id: Option<&str>, name: Option<&str>| SandboxEngine {
        agent_id: id.map(str::to_string),
        name: name.map(str::to_string),
        coverage: coverage(id.unwrap_or_default()),
        network: false,
    };
    Ok(SandboxView {
        settings,
        project_specific,
        method,
        unavailable: support.method.as_ref().err().cloned(),
        network: support.network,
        engines: vec![
            SandboxEngine {
                agent_id: None,
                name: Some("Henia".into()),
                coverage: SandboxCoverage::Commands,
                network: support.network,
            },
            agent(Some("claude-acp"), Some("Claude Code")),
            agent(Some("codex-acp"), Some("Codex")),
            agent(None, None),
        ],
    })
}

/// Windows gives an agent's own process no way to keep its settings and sign-in: they lie
/// in the user's folder, whose rights Henia does not change. Claude Code can pass its
/// commands through a wrapper, the others cannot. Codex has an isolation of its own, but on
/// Windows it lets commands delete files anywhere.
fn coverage(agent_id: &str) -> SandboxCoverage {
    if !cfg!(windows) {
        SandboxCoverage::Full
    } else if agent_id == CLAUDE {
        SandboxCoverage::Commands
    } else {
        SandboxCoverage::Refused
    }
}

const CLAUDE: &str = "claude-acp";

// --- What a session's commands get -------------------------------------------------------

/// How the commands of one session, or one check, are run.
#[derive(Clone, Default)]
pub struct Sandbox(State);

#[derive(Clone, Default)]
enum State {
    #[default]
    Off,
    On(Arc<Plan>),
    /// The settings could not be read: nothing runs.
    Broken(String),
}

struct Plan {
    shared: Arc<Shared>,
    /// Whose settings these are.
    origin: String,
    settings: SandboxSettings,
    /// The folder the commands work on.
    project: PathBuf,
    /// The folder is a copy of the project: its commands do not reach the project itself.
    level: Level,
    tmp: PathBuf,
}

/// Henia's executable that limits itself and becomes the command; this one unless set.
static EXE: OnceLock<PathBuf> = OnceLock::new();

/// Tests: they are another program.
#[doc(hidden)]
pub fn set_exe(exe: PathBuf) {
    let _ = EXE.set(exe);
}

/// Whether this process was started to limit itself and run a command.
pub fn is_wrapper() -> bool {
    std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == henia_sandbox::FLAG || arg == henia_sandbox::BASH_FLAG)
}

/// Does it and returns the exit code.
pub fn run_wrapper() -> i32 {
    henia_sandbox::main(std::env::args_os().skip(1).collect())
}

fn exe() -> Result<PathBuf, String> {
    match EXE.get() {
        Some(exe) => Ok(exe.clone()),
        None => std::env::current_exe().map_err(|e| e.to_string()),
    }
}

impl Shared {
    /// The settings of `project` for commands that work on `folder`. `id` names the
    /// temporary folder.
    pub(crate) fn sandbox_in(self: &Arc<Self>, project: &str, folder: &Path, id: &str) -> Sandbox {
        Sandbox(match settings(&self.store, Some(project)) {
            Ok((settings, _)) if !settings.enabled => State::Off,
            Ok((settings, _)) => State::On(Arc::new(Plan {
                shared: self.clone(),
                level: if Path::new(&origin(project)) == folder {
                    Level::Project
                } else {
                    Level::Copy
                },
                origin: origin(project),
                settings,
                project: folder.to_path_buf(),
                tmp: crate::process::session_tmp(id),
            })),
            Err(error) => State::Broken(error),
        })
    }
}

impl Sandbox {
    /// The command as it is to be spawned: itself with the isolation off, else Henia's
    /// executable that limits itself first. Call it before the streams are set: only the
    /// program, its arguments, environment and folder carry over.
    pub async fn command(&self, command: Command) -> Result<Command, String> {
        let plan = match &self.0 {
            State::Off => return Ok(command),
            State::On(plan) => plan,
            State::Broken(error) => return Err(not_applied(error)),
        };
        let mut policy = plan.policy(None).await.map_err(|e| not_applied(&e))?;
        let command = command.as_std();
        // An agent names some of them: they are for the command, not for the wrapper.
        for (name, value) in command.get_envs() {
            let text = |text: &std::ffi::OsStr| {
                let text = text.to_str().map(str::to_string);
                text.ok_or_else(|| not_applied("An environment variable is not valid text."))
            };
            let value = value.map(text).transpose()?;
            policy.env.push((text(name)?, value));
        }
        let mut outer = Command::new(exe()?);
        crate::process::hide_window(&mut outer);
        outer
            .arg(henia_sandbox::FLAG)
            .arg(command.get_program())
            .args(command.get_args())
            .env(henia_sandbox::POLICY_VAR, text_of(&policy)?);
        if let Some(folder) = command.get_current_dir() {
            outer.current_dir(folder);
        }
        // As `shell_command` does: the whole tree can be killed at once.
        #[cfg(unix)]
        outer.process_group(0);
        Ok(outer)
    }

    /// How an external agent is started, so that the commands it runs itself are limited.
    pub async fn launch(&self, agent_id: &str, mut launch: Launch) -> Result<Launch, String> {
        let plan = match &self.0 {
            State::Off => return Ok(launch),
            State::On(plan) => plan,
            State::Broken(error) => return Err(not_applied(error)),
        };
        let coverage = coverage(agent_id);
        if coverage == SandboxCoverage::Refused {
            return Err(format!(
                "The isolation of commands is on, and on Windows Henia cannot limit the commands \
                 of {}, so it was not started. Use Henia's own engine or Claude Code, or turn the \
                 isolation off for this project.",
                launch.name
            ));
        }
        let mut policy = plan
            .policy(Some(agent_id))
            .await
            .map_err(|e| not_applied(&e))?;
        let exe = exe()?;
        // The agent itself runs with them too.
        for (name, value) in std::mem::take(&mut policy.env) {
            launch.env.extend(value.map(|value| (name, value)));
        }
        let policy_text = text_of(&policy)?;
        launch
            .env
            .push((henia_sandbox::POLICY_VAR.into(), policy_text.clone()));
        if coverage == SandboxCoverage::Full {
            launch.args.splice(
                0..0,
                [
                    henia_sandbox::FLAG.to_string(),
                    launch.program.display().to_string(),
                ],
            );
            launch.program = exe;
            if agent_id == "codex-acp" {
                // Its own isolation does not start inside this one.
                launch
                    .env
                    .push(("CODEX_ACP_EXTERNAL_SANDBOX".into(), "true".into()));
                launch
                    .env
                    .push(("INITIAL_AGENT_MODE".into(), "external-sandbox".into()));
            }
        } else {
            launch.env.extend(claude_env(&exe, &policy, policy_text));
        }
        if agent_id == CLAUDE {
            launch
                .env
                .push(("CLAUDE_CODE_TMPDIR".into(), plan.tmp.display().to_string()));
        }
        Ok(launch)
    }

    /// The options Claude Code's adapter gets with a session when its commands go through
    /// the wrapper. `launch` is what it was started with. The project's own settings, which
    /// its commands can write, cannot change these variables; the PowerShell tool does not
    /// use the wrapper.
    pub fn claude_options(&self, launch: &Launch, options: &mut serde_json::Value) {
        if !matches!(self.0, State::On(_)) || coverage(CLAUDE) != SandboxCoverage::Commands {
            return;
        }
        let env: serde_json::Map<String, serde_json::Value> = launch
            .env
            .iter()
            .filter(|(name, _)| PINNED.contains(&name.as_str()))
            .map(|(name, value)| (name.clone(), value.clone().into()))
            .collect();
        options["settings"] = serde_json::json!({ "env": env });
        if let Some(tools) = options["disallowedTools"].as_array_mut() {
            tools.push("PowerShell".into());
        }
    }

    /// Adds a note to the output of a command that failed the way a denied write does.
    pub fn explain(&self, output: &mut String, exit_code: Option<i32>) {
        if matches!(self.0, State::On(_)) && exit_code != Some(0) && looks_denied(output) {
            if !output.ends_with('\n') {
                output.push('\n');
            }
            output.push_str(NOTE);
        }
    }

    /// What an agent was started with. Another value: it has to start again.
    pub fn fingerprint(&self) -> Option<SandboxSettings> {
        match &self.0 {
            State::On(plan) => Some(plan.settings.clone()),
            _ => None,
        }
    }
}

/// What makes Claude Code run its commands through the wrapper.
const PINNED: [&str; 7] = [
    henia_sandbox::POLICY_VAR,
    "CLAUDE_CODE_SHELL_PREFIX",
    "CLAUDE_CODE_USE_POWERSHELL_TOOL",
    "CLAUDE_CODE_GIT_BASH_PATH",
    // Files and libraries bash loads before it comes to the wrapper.
    "BASH_ENV",
    "ENV",
    "LD_PRELOAD",
];

fn claude_env(exe: &Path, policy: &Policy, policy_text: String) -> Env {
    // Claude Code takes the text before the last ` -` for the program and quotes it itself.
    let exe = exe.display().to_string().replace('\\', "/");
    let bash = policy.git.as_ref().map_or(String::new(), |git| {
        let bash = git.installed.join("bin").join("bash.exe");
        bash.display().to_string()
    });
    let values = [
        policy_text,
        format!("{exe} {}", henia_sandbox::BASH_FLAG),
        "0".into(),
        bash,
    ]
    .into_iter()
    .chain(std::iter::repeat(String::new()));
    PINNED
        .iter()
        .map(|name| name.to_string())
        .zip(values)
        .collect()
}

fn text_of(policy: &Policy) -> Result<String, String> {
    serde_json::to_string(policy).map_err(|e| e.to_string())
}

fn not_applied(error: &str) -> String {
    format!(
        "The isolation of commands is on but could not be applied, so nothing was started. {error}"
    )
}

/// The words of a refused write, from the system or from common tools. The interface looks
/// for the same ones (`lib/sandbox.ts`).
fn looks_denied(output: &str) -> bool {
    let lower = output.to_lowercase();
    [
        "access is denied",
        "permission denied",
        "access to the path",
        "operation not permitted",
        "read-only file system",
        "eacces",
        "eperm",
        "os error 5)",
        "os error 13)",
        "отказано в доступе",
        "accès refusé",
        "zugriff verweigert",
        "acceso denegado",
        "拒绝访问",
        "تم رفض الوصول",
    ]
    .iter()
    .any(|words| lower.contains(words))
}

// --- The folders -------------------------------------------------------------------------

type Env = Vec<(String, String)>;

impl Plan {
    /// The policy with the folders made ready, and the environment that leads temporary
    /// files and caches to them. For an agent as a whole: `agent_id`.
    async fn policy(self: &Arc<Self>, agent_id: Option<&str>) -> Result<Policy, String> {
        let (plan, agent) = (self.clone(), agent_id.map(str::to_string));
        tokio::task::spawn_blocking(move || plan.make_policy(agent.as_deref()))
            .await
            .map_err(|e| e.to_string())?
    }

    fn make_policy(&self, agent_id: Option<&str>) -> Result<Policy, String> {
        let support = henia_sandbox::support();
        let method = support.method.clone()?;
        let data = &self.shared.data_dir;
        let own = data.join(FOLDER);
        let caches = own.join("cache");
        std::fs::create_dir_all(&caches).map_err(|e| format!("{}: {e}", caches.display()))?;
        // Made here for a check, which has no session to make it.
        crate::process::make_private(&self.tmp);

        allowed(&self.project, data)?;
        let mut write = vec![self.project.clone()];
        write.extend(git_folder(&self.project));
        let own_folders = write.len();
        for folder in &self.settings.folders {
            allowed(Path::new(folder), data)?;
            write.push(folder.into());
        }
        let users = write.len();
        write.extend([self.tmp.clone(), caches.clone()]);
        if method != Method::LowIntegrity {
            write.extend(user_caches());
            if coverage(agent_id.unwrap_or_default()) == SandboxCoverage::Full {
                write.extend(agent_id.into_iter().flat_map(agent_folders));
            }
        }
        for path in &mut write {
            *path = path
                .canonicalize()
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let tmp = self.tmp.canonicalize().map_err(|e| e.to_string())?;
        let git = if method == Method::LowIntegrity {
            let _one = lock(&LABELS);
            for (at, folder) in write.iter().enumerate() {
                // Written down first: a crash half way is taken back all the same.
                if at < users {
                    self.note_label(folder, at >= own_folders)?;
                }
                // The git folder, added folders and caches serve the project and its copies.
                let shared = at > 0 && *folder != tmp;
                let level = if shared { Level::Copy } else { self.level };
                henia_sandbox::prepare(folder, level)?;
            }
            henia_sandbox::private_git(&own, self.level)?
        } else {
            None
        };
        if git.is_none() && cfg!(windows) && agent_id == Some(CLAUDE) {
            return Err("Claude Code needs Git for Windows for that.".into());
        }
        let policy = Policy {
            write,
            // An agent cannot work without its service.
            block_network: self.settings.block_network && agent_id.is_none(),
            env: environment(&self.tmp, &caches)
                .into_iter()
                .map(|(name, value)| (name, Some(value)))
                .collect(),
            level: self.level,
            git,
        };
        if policy.block_network && !support.network {
            return Err("The network of commands cannot be cut on this computer.".into());
        }
        Ok(policy)
    }

    fn note_label(&self, folder: &Path, added: bool) -> Result<(), String> {
        let store = &self.shared.store;
        let label = Label {
            folder: folder.to_path_buf(),
            origin: self.origin.clone(),
            added,
        };
        let mut all: Vec<Label> = store.json_setting(LABELLED)?.unwrap_or_default();
        if all.contains(&label) {
            return Ok(());
        }
        all.push(label);
        store.set_json_setting(LABELLED, &all)
    }
}

fn environment(tmp: &Path, caches: &Path) -> Env {
    let mut env: Env = if cfg!(windows) {
        ["TEMP", "TMP"].as_slice()
    } else {
        ["TMPDIR"].as_slice()
    }
    .iter()
    .map(|name| (name.to_string(), tmp.display().to_string()))
    .collect();
    // Tools that stop when they cannot write their cache, and lose only time without it.
    for (name, folder) in [
        ("npm_config_cache", "npm"),
        ("YARN_CACHE_FOLDER", "yarn"),
        ("PIP_CACHE_DIR", "pip"),
        ("GOCACHE", "go-build"),
        ("GRADLE_USER_HOME", "gradle"),
        ("DOTNET_CLI_HOME", "dotnet"),
    ] {
        env.push((name.into(), caches.join(folder).display().to_string()));
    }
    env
}

/// Caches of packages in the user's folder, where they are: downloading them again for
/// every project would be a waste. Windows would need their rights changed, so there they
/// are read only.
fn user_caches() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let cargo = std::env::var_os("CARGO_HOME").map_or(home.join(".cargo"), PathBuf::from);
    [
        // Not the whole folder: `bin` is on the search path.
        cargo.join("registry"),
        cargo.join("git"),
        cargo.join(".package-cache"),
        cargo.join(".package-cache-mutate"),
        cargo.join(".global-cache"),
        home.join("go/pkg"),
        home.join(".m2/repository"),
        home.join(".nuget/packages"),
        home.join(".local/share/pnpm/store"),
        home.join("Library/pnpm/store"),
    ]
    .into_iter()
    .filter(|path| path.exists())
    .collect()
}

/// Where an agent keeps its settings, sign-in and history.
fn agent_folders(agent_id: &str) -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else {
        return Vec::new();
    };
    let (variable, names): (&str, &[&str]) = match agent_id {
        "claude-acp" => ("CLAUDE_CONFIG_DIR", &[".claude", ".claude.json"]),
        "codex-acp" => ("CODEX_HOME", &[".codex"]),
        "gemini" => ("", &[".gemini"]),
        "qwen-code" => ("", &[".qwen"]),
        "github-copilot-cli" => ("", &[".copilot"]),
        "opencode" => (
            "",
            &[
                ".config/opencode",
                ".local/share/opencode",
                ".local/state/opencode",
                ".cache/opencode",
            ],
        ),
        "goose" => (
            "",
            &[".config/goose", ".local/share/goose", ".local/state/goose"],
        ),
        "cline" => ("", &[".cline"]),
        "cursor" => ("", &[".cursor", ".config/cursor"]),
        "kilo" => (
            "",
            &[
                ".kilo",
                ".config/kilo",
                ".local/share/kilo",
                ".local/state/kilo",
            ],
        ),
        _ => ("", &[]),
    };
    std::env::var_os(variable)
        .map(PathBuf::from)
        .into_iter()
        .chain(names.iter().map(|name| home.join(name)))
        .filter(|path| path.exists())
        .collect()
}

/// A folder that holds the user's whole home, the system or Henia's own data is no limit.
fn allowed(folder: &Path, data_dir: &Path) -> Result<(), String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let folder = real(folder);
    let holds = |path: PathBuf| real(&path).starts_with(&folder);
    let system = ["SystemRoot", "ProgramFiles", "ProgramData"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|path| holds(path.into()));
    if folder.parent().is_none()
        || system
        || dirs::home_dir().is_some_and(holds)
        || holds(data_dir.to_path_buf())
    {
        return Err(format!(
            "{} is too wide a folder for commands to write to.",
            crate::removal::shown(&folder)
        ));
    }
    Ok(())
}

/// The git folder of the project when it lies outside it: the project is a folder inside a
/// repository, or a worktree. The commands can write the project's `.git` file, so what it
/// names is taken only when the repository names this worktree too.
fn git_folder(project: &Path) -> Option<PathBuf> {
    let project = project.canonicalize().ok()?;
    let dot_git = project
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|path| path.symlink_metadata().is_ok())?;
    let kind = dot_git.symlink_metadata().ok()?.file_type();
    if kind.is_dir() {
        return (!dot_git.starts_with(&project)).then_some(dot_git);
    }
    if !kind.is_file() {
        return None;
    }
    let read = |path: &Path| std::fs::read_to_string(path).ok();
    let pointer = read(&dot_git)?;
    let admin = dot_git
        .parent()?
        .join(pointer.trim().strip_prefix("gitdir:")?.trim())
        .canonicalize()
        .ok()?;
    let worktrees = admin.parent()?;
    let common = worktrees.parent()?;
    let back = admin.join(read(&admin.join("gitdir"))?.trim());
    (worktrees.file_name()? == "worktrees"
        && !admin.starts_with(&project)
        && common.join("objects").is_dir()
        && back.canonicalize().ok()? == dot_git.canonicalize().ok()?)
    .then(|| common.to_path_buf())
}

// --- Windows: labels ---------------------------------------------------------------------

/// A folder with a low label, and the project whose settings asked for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Label {
    folder: PathBuf,
    origin: String,
    /// The user added it. Else it is the project, its git folder or one of its copies.
    added: bool,
}

/// One change of labels at a time.
static LABELS: Mutex<()> = Mutex::new(());

/// Takes the labels off the folders no project's isolation needs any more. Runs after the
/// settings changed and at the start, where it finishes what a crash cut short.
pub(crate) fn tidy(shared: &Shared) -> Result<(), String> {
    if !cfg!(windows) {
        return Ok(());
    }
    let _one = lock(&LABELS);
    let store = &shared.store;
    let all: Vec<Label> = store.json_setting(LABELLED)?.unwrap_or_default();
    let mut kept = Vec::new();
    let mut gone = Vec::new();
    for label in all {
        let (settings, _) = settings(store, Some(&label.origin))?;
        let asked = || {
            let same = |f: &String| Path::new(f).canonicalize().is_ok_and(|f| f == label.folder);
            settings.folders.iter().any(same)
        };
        if settings.enabled && label.folder.exists() && (!label.added || asked()) {
            kept.push(label);
        } else {
            gone.push(label);
        }
    }
    if gone.is_empty() {
        return Ok(());
    }
    for label in gone {
        if kept.iter().any(|k: &Label| k.folder == label.folder) {
            continue;
        }
        if let Err(error) = henia_sandbox::restore(&label.folder) {
            eprintln!("henia: {error}");
            // Tried again at the next start.
            kept.push(label);
        }
    }
    store.set_json_setting(LABELLED, &kept)
}
