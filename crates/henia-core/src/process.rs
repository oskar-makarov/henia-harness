//! Child processes: no console window, and none outlives Henia.
//!
//! Henia is a windowed app. On Windows a console program started from it gets a new
//! console window unless told otherwise, so every helper program would flash on screen.
//! Every `Command` in this crate goes through `hide_window` or `hide_window_std`.
//!
//! The owner's rule: Henia must not let memory fill up with junk. So on Windows the whole
//! Henia process sits in a Job Object that kills everything in it when its last handle
//! closes, a crash included. Programs Henia opens for the user (their browser, a file)
//! break away from the job with `spawn_detached`. Elsewhere each supervised child gets its
//! own process group, the groups are killed on shutdown, and what a crash left behind is
//! found at the next start by the marker below. Programs of other apps are never touched.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use henia_protocol::{OrphanProcess, ProcessInfo, ProcessKind};

/// Re-exported for the desktop app, which does not depend on the protocol crate.
pub use henia_protocol::ProcessKind as Kind;
use sysinfo::{
    Pid, Process, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System, UpdateKind,
};

use crate::{lock, now_ms};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;

/// Set on every supervised child, inherited by what it starts: `<pid>-<start time>` of
/// the Henia process that started it.
pub const OWNER_VAR: &str = "HENIA_OWNER";
/// Set on what a session starts, inherited like the owner marker: the session's id. It
/// finds a dev server or a headless browser whose parent has already exited.
pub const SESSION_VAR: &str = "HENIA_SESSION";
/// The session's folder for temporary files, removed with what the session left.
pub const TMP_VAR: &str = "HENIA_TMP";

/// Keeps a tokio child process from opening a console window. No effect outside Windows.
pub(crate) fn hide_window(command: &mut tokio::process::Command) {
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    #[cfg(not(windows))]
    let _ = command;
}

/// The same for a `std::process::Command`.
pub(crate) fn hide_window_std(command: &mut std::process::Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = command;
}

/// Puts this process in a Job Object that kills all its children when Henia ends, however
/// it ends. Call once, first thing in `main`. Without it (tests, an outer job that refuses)
/// children are still stopped on a normal exit and found as orphans after a crash.
pub fn init() {
    let _ = owner();
    #[cfg(windows)]
    {
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_kill_on_job_close().limit_breakaway_ok();
        match win32job::Job::create_with_limit_info(&info) {
            Ok(job) => match job.assign_current_process() {
                // Kept open as long as the process lives; closing it is the kill.
                Ok(()) => {
                    let _ = JOB.set(job);
                }
                Err(e) => eprintln!("henia: cannot put Henia in a job object: {e}"),
            },
            Err(e) => eprintln!("henia: cannot create a job object: {e}"),
        }
    }
}

#[cfg(windows)]
static JOB: OnceLock<win32job::Job> = OnceLock::new();

/// Before Henia hands over to an installer or a new copy of itself: stops its children,
/// then lets what it starts from now on outlive it. `rearm` undoes it if the hand-over fails.
pub fn release() {
    stop_all();
    #[cfg(windows)]
    if let Some(job) = JOB.get() {
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_breakaway_ok();
        let _ = job.set_extended_limit_info(&info);
    }
}

pub fn rearm() {
    #[cfg(windows)]
    if let Some(job) = JOB.get() {
        let mut info = win32job::ExtendedLimitInfo::new();
        info.limit_kill_on_job_close().limit_breakaway_ok();
        let _ = job.set_extended_limit_info(&info);
    }
}

/// This process as the marker names it.
fn owner() -> &'static str {
    static OWNER: OnceLock<String> = OnceLock::new();
    OWNER.get_or_init(|| {
        let pid = std::process::id();
        let me = Pid::from_u32(pid);
        let start = System::new()
            .ok()
            .and_then(|mut system| {
                system.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&[me]),
                    false,
                    ProcessRefreshKind::nothing(),
                );
                system.process(me).map(|p| p.start_time())
            })
            .unwrap_or(0);
        format!("{pid}-{start}")
    })
}

struct Entry {
    kind: ProcessKind,
    label: String,
    started_at: u64,
    session: Option<String>,
    /// For an agent: when its first turn began, in seconds. What it starts after that is
    /// its work; what it started before is part of the agent itself.
    working_since: Option<u64>,
}

fn registry() -> &'static Mutex<HashMap<u32, Entry>> {
    static REGISTRY: OnceLock<Mutex<HashMap<u32, Entry>>> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// Marks a child before it starts: the owner marker, and on Unix its own process group.
pub(crate) fn supervise(command: &mut tokio::process::Command) {
    // Standard compiler/worker limits are defaults only. Explicit command settings,
    // including env_remove, and the user's inherited environment take precedence.
    let threads = std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 4));
    for name in ["CARGO_BUILD_JOBS", "RAYON_NUM_THREADS"] {
        if std::env::var_os(name).is_none()
            && !command.as_std().get_envs().any(|(key, _)| {
                if cfg!(windows) {
                    key.to_string_lossy().eq_ignore_ascii_case(name)
                } else {
                    key == name
                }
            })
        {
            command.env(name, threads.to_string());
        }
    }
    command.env(OWNER_VAR, owner());
    #[cfg(unix)]
    command.process_group(0);
}

/// Starts a supervised child without a console window and lists it on the Processes page.
pub(crate) fn spawn(
    command: &mut tokio::process::Command,
    kind: ProcessKind,
    label: &str,
) -> std::io::Result<tokio::process::Child> {
    hide_window(command);
    supervise(command);
    let session = command
        .as_std()
        .get_envs()
        .find(|(key, _)| *key == SESSION_VAR)
        .and_then(|(_, value)| value?.to_str().map(str::to_string));
    let child = command.spawn()?;
    if let Some(pid) = child.id() {
        register(pid, kind, label);
        if let Some(entry) = lock(registry()).get_mut(&pid) {
            entry.session = session;
        }
    }
    Ok(child)
}

/// Marks a command as started by a session, before `spawn`.
pub(crate) fn for_session(command: &mut tokio::process::Command, session_id: &str) {
    command.envs(session_env(session_id));
}

/// The variables a program of a session gets. Makes its temporary folder.
pub(crate) fn session_env(session_id: &str) -> [(String, String); 2] {
    let tmp = session_tmp(session_id);
    make_private(&tmp);
    [
        (SESSION_VAR.to_string(), session_id.to_string()),
        (TMP_VAR.to_string(), tmp.display().to_string()),
    ]
}

pub(crate) fn session_tmp(session_id: &str) -> std::path::PathBuf {
    // The id names a folder: nothing but what ids are made of.
    let name: String = session_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    tmp_base().join(if name.is_empty() { "unnamed" } else { &name })
}

/// Where the sessions' temporary folders are. The system's temporary folder is each user's
/// own on Windows.
#[cfg(not(unix))]
fn tmp_base() -> std::path::PathBuf {
    std::env::temp_dir().join("henia-session")
}

/// `/tmp` is shared by every user of a server, who could take a name there first: the
/// folders go into the user's own cache.
#[cfg(unix)]
fn tmp_base() -> std::path::PathBuf {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    match absolute("XDG_CACHE_HOME").or_else(|| absolute("HOME").map(|home| home.join(".cache"))) {
        Some(cache) => cache.join("henia-session"),
        // No home to keep it in: a name nobody can guess.
        None => {
            static NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            std::env::temp_dir().join(NAME.get_or_init(|| format!("henia-{}", crate::new_id())))
        }
    }
}

/// Makes the folder and, on Unix, its parents the user's alone.
pub(crate) fn make_private(folder: &std::path::Path) {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    let _ = builder.create(folder);
}

/// An agent's turn begins: from now on what it starts is its work.
pub(crate) fn working(pid: u32) {
    if let Some(entry) = lock(registry()).get_mut(&pid) {
        entry.working_since.get_or_insert(now_ms() / 1000);
    }
}

/// Lists a child started elsewhere (the terminals of the desktop app) on the Processes page.
pub fn register(pid: u32, kind: ProcessKind, label: &str) {
    lock(registry()).insert(
        pid,
        Entry {
            kind,
            label: label.to_string(),
            started_at: now_ms(),
            session: None,
            working_since: None,
        },
    );
}

pub fn unregister(pid: u32) {
    lock(registry()).remove(&pid);
}

/// A private job for an ACP process and its MCP descendants. The app-wide job remains
/// responsible for Henia itself; closing this one stops only this connection's tree.
#[cfg(windows)]
pub(crate) fn child_job(child: &tokio::process::Child) -> Option<win32job::Job> {
    let mut info = win32job::ExtendedLimitInfo::new();
    info.limit_kill_on_job_close();
    let result = win32job::Job::create_with_limit_info(&info).and_then(|job| {
        job.assign_process(child.raw_handle().unwrap_or_default() as isize)?;
        Ok(job)
    });
    match result {
        Ok(job) => Some(job),
        Err(error) => {
            eprintln!("henia: cannot supervise the ACP subtree with a job: {error}");
            None
        }
    }
}

/// Conservative idle cleanup: a native agent may host a user dev server. A failed scan
/// is not permission to stop it. Stdio MCP children normally have no listening sockets.
pub(crate) fn tree_has_listener(pid: u32) -> Option<bool> {
    let system = scan(false)?;
    let pids: HashSet<_> = tree(&system, Pid::from_u32(pid))
        .into_iter()
        .map(|p| p.as_u32())
        .collect();
    let sockets = listeners::get_all().ok()?;
    Some(sockets.iter().any(|socket| {
        pids.contains(&socket.process.pid)
            && socket.protocol == listeners::Protocol::TCP
            && matches!(
                socket.state,
                listeners::SocketState::Listen | listeners::SocketState::Unknown
            )
    }))
}

/// The marker a supervised child carries, for code that builds its own commands.
pub fn owner_marker() -> (&'static str, &'static str) {
    (OWNER_VAR, owner())
}

/// Starts a program for the user, outside Henia's job, so that closing Henia leaves it
/// open: their browser, a file, a terminal, the updated Henia. `flags` are Windows creation
/// flags. When an outer job does not allow breaking away, it starts inside the job.
pub fn spawn_detached(
    command: &mut std::process::Command,
    flags: u32,
) -> std::io::Result<std::process::Child> {
    // Intentional handovers and user programs must not inherit a previous owner's marker.
    command.env_remove(OWNER_VAR);
    command.env_remove(SESSION_VAR);
    command.env_remove(TMP_VAR);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        match command.spawn() {
            // ERROR_ACCESS_DENIED: the job Henia runs in forbids breaking away.
            Err(e) if e.raw_os_error() == Some(5) => {
                command.creation_flags(flags);
                command.spawn()
            }
            other => other,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = flags;
        command.spawn()
    }
}

/// All processes of the computer. `None` where the system cannot be read.
fn scan(environ: bool) -> Option<System> {
    scan_with(environ, environ)
}

fn scan_with(environ: bool, cmd: bool) -> Option<System> {
    let mut system = System::new().ok()?;
    let mut what = ProcessRefreshKind::nothing().with_memory();
    if environ {
        what = what.with_environ(UpdateKind::Always);
    }
    if cmd {
        what = what.with_cmd(UpdateKind::Always);
    }
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, what);
    Some(system)
}

/// The process if it still runs. On Unix an ended process stays listed until its parent
/// collects it, and in a container without an init that may be never.
fn running(system: &System, pid: Pid) -> Option<&Process> {
    system
        .process(pid)
        .filter(|p| p.status() != ProcessStatus::Zombie)
}

/// The process and everything below it, parents first. A child must have started after
/// its parent: a pid reused by an unrelated program is not taken for a child.
fn tree(system: &System, root: Pid) -> Vec<Pid> {
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, process) in system.processes() {
        if let Some(parent) = process.parent() {
            children.entry(parent).or_default().push(*pid);
        }
    }
    let mut out = vec![root];
    let mut seen: HashSet<Pid> = HashSet::from([root]);
    let mut i = 0;
    while i < out.len() {
        let parent = out[i];
        let started = system.process(parent).map(|p| p.start_time()).unwrap_or(0);
        for child in children.get(&parent).into_iter().flatten() {
            let later = system
                .process(*child)
                .is_some_and(|p| p.start_time() >= started);
            if later && seen.insert(*child) {
                out.push(*child);
            }
        }
        i += 1;
    }
    out
}

/// The pids in the tree of each root that still runs, from one light scan of the system.
pub(crate) fn trees(roots: &[u32]) -> HashMap<u32, Vec<u32>> {
    let Ok(mut system) = System::new() else {
        return HashMap::new();
    };
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    roots
        .iter()
        .filter(|root| running(&system, Pid::from_u32(**root)).is_some())
        .map(|root| {
            let pids = tree(&system, Pid::from_u32(*root));
            (*root, pids.into_iter().map(|p| p.as_u32()).collect())
        })
        .collect()
}

/// Kills a tree, the deepest first so nothing starts again under a dead parent.
fn kill_tree(system: &System, root: Pid) {
    kill_candidates(system, tree(system, root).into_iter().rev());
}

fn kill_candidates(system: &System, pids: impl IntoIterator<Item = Pid>) {
    let identities: Vec<_> = pids
        .into_iter()
        .filter_map(|pid| system.process(pid).map(|p| (pid, p.start_time())))
        .collect();
    kill_identities(&identities);
}

fn kill_identities(identities: &[(Pid, u64)]) {
    let Ok(mut current) = System::new() else {
        return;
    };
    let mut seen = HashSet::new();
    #[cfg(windows)]
    let mut targets = Vec::new();
    for &(pid, started) in identities {
        if !seen.insert(pid) {
            continue;
        }
        current.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let Some(process) = current.process(pid) else {
            continue;
        };
        if started != process.start_time() {
            continue;
        }
        #[cfg(not(windows))]
        process.kill();
        #[cfg(windows)]
        targets.push(pid);
    }
    #[cfg(windows)]
    taskkill(&targets);
}

/// One `taskkill` for the whole list: starting it takes seconds on a busy machine, so one per
/// process with a short wait ended the helper before it had stopped anything.
#[cfg(windows)]
fn taskkill(pids: &[Pid]) {
    // sysinfo's Windows kill waits indefinitely for taskkill. Bound and reap our helper.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    for chunk in pids.chunks(100) {
        let mut command = std::process::Command::new("taskkill.exe");
        command.arg("/F");
        for pid in chunk {
            command.args(["/PID", &pid.to_string()]);
        }
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        hide_window_std(&mut command);
        let Ok(mut child) = command.spawn() else {
            continue;
        };
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20))
                }
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
}

/// Is the registered process still the one Henia started, not a program that got its pid?
fn alive(system: &System, pid: u32, entry: &Entry) -> bool {
    running(system, Pid::from_u32(pid)).is_some_and(|p| {
        let started = p.start_time().saturating_mul(1000);
        started <= entry.started_at.saturating_add(5_000)
            && started.saturating_add(120_000) >= entry.started_at
    })
}

/// The owner and session markers of a process, if it has them.
type Mark = Option<(String, String)>;

/// Reading the environment of every process is slow, so each process is read once.
fn marks(system: &System) -> HashMap<Pid, (String, String)> {
    static SEEN: OnceLock<Mutex<HashMap<(Pid, u64), Mark>>> = OnceLock::new();
    let mut seen = lock(SEEN.get_or_init(Default::default));
    let now = now_ms() / 1000;
    let processes: Vec<(Pid, u64)> = system
        .processes()
        .iter()
        // Linux lists threads too.
        .filter(|(_, p)| p.thread_kind().is_none())
        .map(|(pid, p)| (*pid, p.start_time()))
        .collect();
    let unknown: Vec<Pid> = processes
        .iter()
        .filter(|key| !seen.contains_key(key))
        .map(|(pid, _)| *pid)
        .collect();
    let mut read = HashMap::new();
    if !unknown.is_empty() {
        if let Ok(mut fresh) = System::new() {
            fresh.refresh_processes_specifics(
                ProcessesToUpdate::Some(&unknown),
                false,
                ProcessRefreshKind::nothing().with_environ(UpdateKind::Always),
            );
            for pid in &unknown {
                let Some(process) = fresh.process(*pid) else {
                    continue;
                };
                let var = |name: &str| {
                    process
                        .environ()
                        .iter()
                        .filter_map(|v| v.to_str())
                        .find_map(|v| v.strip_prefix(name)?.strip_prefix('='))
                        .map(str::to_string)
                };
                read.insert(*pid, var(OWNER_VAR).zip(var(SESSION_VAR)));
            }
        }
    }
    let alive: HashSet<(Pid, u64)> = processes.iter().copied().collect();
    seen.retain(|key, _| alive.contains(key));
    let mut out = HashMap::new();
    for key in processes {
        let mark = match seen.get(&key) {
            Some(mark) => mark.clone(),
            None => {
                let mark = read.remove(&key.0).flatten();
                // A process that has only just started may not show its own environment
                // yet: an empty answer is asked for again.
                if mark.is_some() || key.1.saturating_add(5) < now {
                    seen.insert(key, mark.clone());
                }
                mark
            }
        };
        if let Some(mark) = mark {
            out.insert(key.0, mark);
        }
    }
    out
}

/// Did this run of Henia, or one that has ended, start it?
fn ours(system: &System, owner_marker: &str) -> bool {
    owner_marker == owner() || owner_gone(system, owner_marker)
}

/// Programs the user works in themselves. A command that opened one (a link in a browser
/// that was not running yet) does not make it the session's to stop.
fn users_program(name: &str, cmd: &[std::ffi::OsString]) -> bool {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    if name == "explorer" {
        return true;
    }
    let browser = [
        "chrome", "msedge", "firefox", "brave", "opera", "chromium", "safari",
    ]
    .contains(&name);
    browser
        && !cmd.iter().filter_map(|a| a.to_str()).any(|a| {
            a.starts_with("--headless")
                || a.starts_with("-headless")
                || a.starts_with("--remote-debugging-")
                || a.strip_prefix("--user-data-dir=")
                    .is_some_and(|dir| in_temp(Path::new(dir)))
        })
}

fn in_temp(path: &Path) -> bool {
    let temp = std::env::temp_dir();
    let (path, temp) = if cfg!(windows) {
        (
            std::path::PathBuf::from(path.to_string_lossy().to_lowercase().replace('/', "\\")),
            std::path::PathBuf::from(temp.to_string_lossy().to_lowercase()),
        )
    } else {
        (path.to_path_buf(), temp)
    };
    path != temp
        && path.starts_with(&temp)
        && !path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
}

/// What a session started and still runs.
pub(crate) struct Left {
    pub pid: u32,
    pub started: u64,
    pub parent: Option<u32>,
    pub name: String,
    pub memory_bytes: u64,
    pub ports: Vec<u16>,
    /// One of the user's own programs: listed, never stopped with the rest.
    pub users: bool,
    /// A browser profile it uses in the temporary folder.
    pub temp: Option<std::path::PathBuf>,
}

/// The processes of these sessions, found by their markers and by the trees of what they
/// started. The agents and servers themselves are not among them.
fn left_pids(system: &System, ids: Option<&HashSet<String>>) -> HashMap<Pid, String> {
    let marks = marks(system);
    let wanted = |s: &str| ids.is_none_or(|ids| ids.contains(s));
    let mut out: HashMap<Pid, String> = marks
        .iter()
        .filter(|(_, (by, session))| wanted(session) && ours(system, by))
        .map(|(pid, (_, session))| (*pid, session.clone()))
        .collect();
    let mut itself: HashSet<Pid> = HashSet::from([Pid::from_u32(std::process::id())]);
    let registry = lock(registry());
    for (pid, entry) in registry.iter() {
        if !alive(system, *pid, entry) {
            continue;
        }
        let members = tree(system, Pid::from_u32(*pid));
        match entry.kind {
            ProcessKind::Command | ProcessKind::Terminal => {
                if let Some(session) = entry.session.as_ref().filter(|s| wanted(s)) {
                    for member in members {
                        out.entry(member).or_insert_with(|| session.clone());
                    }
                }
            }
            ProcessKind::Agent => itself.extend(members.into_iter().filter(|member| {
                member.as_u32() == *pid
                    || entry.working_since.is_none_or(|since| {
                        system
                            .process(*member)
                            .is_some_and(|p| p.start_time() <= since)
                    })
            })),
            _ => itself.extend(members),
        }
    }
    out.retain(|pid, _| {
        !itself.contains(pid)
            && system.process(*pid).is_some_and(|p| {
                p.thread_kind().is_none() && !p.name().eq_ignore_ascii_case("conhost.exe")
            })
    });
    out
}

/// The listening TCP ports of each process. Empty where the system will not say.
fn ports() -> HashMap<u32, Vec<u16>> {
    let mut out: HashMap<u32, Vec<u16>> = HashMap::new();
    for socket in listeners::get_all().into_iter().flatten() {
        if socket.protocol == listeners::Protocol::TCP
            && matches!(
                socket.state,
                listeners::SocketState::Listen | listeners::SocketState::Unknown
            )
        {
            out.entry(socket.process.pid)
                .or_default()
                .push(socket.socket.port());
        }
    }
    for list in out.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    out
}

/// What the sessions left running, parents before their children.
pub(crate) fn left(ids: &HashSet<String>) -> Vec<Left> {
    let Some(system) = scan(false) else {
        return Vec::new();
    };
    let found = left_pids(&system, Some(ids));
    if found.is_empty() {
        return Vec::new();
    }
    let pids: Vec<Pid> = found.keys().copied().collect();
    let mut details = System::new().ok();
    if let Some(details) = &mut details {
        details.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            false,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
        );
    }
    let ports = ports();
    let mut out: Vec<Left> = found
        .into_keys()
        .filter_map(|pid| {
            let process = system.process(pid)?;
            let name = process.name().to_string_lossy().into_owned();
            let cmd = details
                .as_ref()
                .and_then(|d| d.process(pid))
                .map(|p| p.cmd().to_vec())
                .unwrap_or_default();
            Some(Left {
                pid: pid.as_u32(),
                started: process.start_time(),
                parent: process.parent().map(|p| p.as_u32()),
                users: users_program(&name, &cmd),
                temp: cmd
                    .iter()
                    .filter_map(|a| a.to_str()?.strip_prefix("--user-data-dir="))
                    .map(std::path::PathBuf::from)
                    .find(|dir| in_temp(dir)),
                memory_bytes: process.memory(),
                ports: ports.get(&pid.as_u32()).cloned().unwrap_or_default(),
                name,
            })
        })
        .collect();
    out.sort_by_key(|p| (p.started, p.pid));
    out
}

/// Stops these of what `left` found, only while each is still the same process.
pub(crate) fn stop_left(found: &[&Left]) {
    let identities: Vec<(Pid, u64)> = found
        .iter()
        .rev()
        .map(|p| (Pid::from_u32(p.pid), p.started))
        .collect();
    kill_identities(&identities);
    for p in found {
        unregister(p.pid);
    }
}

/// Which of these are the user's own programs.
fn users_among<'a>(system: &System, pids: impl Iterator<Item = &'a Pid>) -> HashSet<Pid> {
    let pids: Vec<Pid> = pids.copied().collect();
    let Ok(mut details) = System::new() else {
        return HashSet::new();
    };
    details.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        false,
        ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
    );
    pids.into_iter()
        .filter(|pid| {
            system.process(*pid).is_some_and(|p| {
                let cmd = details.process(*pid).map_or(&[][..], |d| d.cmd());
                users_program(&p.name().to_string_lossy(), cmd)
            })
        })
        .collect()
}

/// Supervised children that still run, with the memory of their trees, and what sessions
/// left running after the command that started it ended.
pub fn list() -> Vec<ProcessInfo> {
    let Some(system) = scan(false) else {
        return Vec::new();
    };
    let found = left_pids(&system, None);
    let users = users_among(&system, found.keys());
    let ports = ports();
    let mut registry = lock(registry());
    registry.retain(|pid, entry| alive(&system, *pid, entry));
    let mut covered: HashSet<Pid> = HashSet::new();
    let info = |pid: Pid,
                kind: ProcessKind,
                label: String,
                started_at: u64,
                session_id: Option<String>,
                members: &[Pid]| {
        let mut listening: Vec<u16> = members
            .iter()
            .filter_map(|p| ports.get(&p.as_u32()))
            .flatten()
            .copied()
            .collect();
        listening.sort_unstable();
        listening.dedup();
        ProcessInfo {
            pid: pid.as_u32(),
            kind,
            label,
            memory_bytes: members
                .iter()
                .filter_map(|p| system.process(*p))
                .map(|p| p.memory())
                .sum(),
            processes: members.len() as u32,
            started_at,
            session_id,
            ports: listening,
        }
    };
    let mut out: Vec<ProcessInfo> = registry
        .iter()
        .map(|(pid, entry)| {
            let mut members = tree(&system, Pid::from_u32(*pid));
            // What an agent started in its turns is listed by itself, under its session.
            if entry.kind == ProcessKind::Agent {
                members.retain(|m| !found.contains_key(m));
            }
            covered.extend(members.iter().copied());
            // A session is named only where cleaning up after it stops the row.
            let session = entry
                .session
                .clone()
                .filter(|_| matches!(entry.kind, ProcessKind::Command | ProcessKind::Terminal));
            info(
                Pid::from_u32(*pid),
                entry.kind,
                entry.label.clone(),
                entry.started_at,
                session,
                &members,
            )
        })
        .collect();
    drop(registry);
    for (pid, session) in &found {
        let Some(process) = system.process(*pid) else {
            continue;
        };
        let top = !process
            .parent()
            .is_some_and(|parent| found.contains_key(&parent));
        if covered.contains(pid) || !top {
            continue;
        }
        let members = tree(&system, *pid);
        out.push(info(
            *pid,
            ProcessKind::Command,
            process.name().to_string_lossy().into_owned(),
            process.start_time().saturating_mul(1000),
            (!users.contains(pid)).then(|| session.clone()),
            &members,
        ));
    }
    out.sort_by_key(|p| p.started_at);
    out
}

/// Stops a supervised child, or something a session left running, and its tree. Any other
/// pid is refused.
pub fn stop(pid: u32) -> Result<(), String> {
    let refused = || "Henia did not start this process.".to_string();
    let system = scan(false).ok_or("Cannot read the list of processes.")?;
    let known = lock(registry())
        .get(&pid)
        .is_some_and(|entry| alive(&system, pid, entry));
    if !known && !left_pids(&system, None).contains_key(&Pid::from_u32(pid)) {
        return Err(refused());
    }
    kill_tree(&system, Pid::from_u32(pid));
    unregister(pid);
    Ok(())
}

/// Stops every supervised child. For a normal exit where no job object does it.
pub fn stop_all() {
    let pids: Vec<u32> = lock(registry()).keys().copied().collect();
    if pids.is_empty() {
        return;
    }
    let Some(system) = scan(false) else {
        return;
    };
    for pid in pids {
        let known = lock(registry())
            .get(&pid)
            .is_some_and(|entry| alive(&system, pid, entry));
        if known {
            kill_tree(&system, Pid::from_u32(pid));
        }
        unregister(pid);
    }
}

/// Processes started with exactly this argument, such as a browser profile, and among
/// them the roots: those whose parent is not one of them.
fn with_arg(system: &System, arg: &str) -> (Vec<Pid>, Vec<Pid>) {
    let all: Vec<Pid> = system
        .processes()
        .iter()
        .filter(|(_, p)| p.cmd().iter().any(|a| a.to_str() == Some(arg)))
        .map(|(pid, _)| *pid)
        .collect();
    let roots = all
        .iter()
        .copied()
        .filter(|pid| {
            system
                .process(*pid)
                .and_then(|p| p.parent())
                .is_none_or(|parent| !all.contains(&parent))
        })
        .collect();
    (all, roots)
}

/// Lists the processes started with `arg` (a browser that handed its work to a new
/// process right away) under `kind` in place of `started`, which may have exited.
pub(crate) fn adopt(started: Option<u32>, arg: &str, kind: ProcessKind, label: &str) {
    let Some(system) = scan_with(false, true) else {
        return;
    };
    let (_, roots) = with_arg(&system, arg);
    if roots.is_empty() {
        return;
    }
    if let Some(pid) = started {
        unregister(pid);
    }
    for root in roots {
        register(root.as_u32(), kind, label);
    }
}

/// Stops every process started with `arg`, with what they started.
pub(crate) fn stop_with_arg(arg: &str) {
    let Some(system) = scan_with(false, true) else {
        return;
    };
    let (all, roots) = with_arg(&system, arg);
    let candidates: Vec<_> = roots
        .iter()
        .flat_map(|root| tree(&system, *root).into_iter().rev())
        .chain(all)
        .collect();
    kill_candidates(&system, candidates);
    for root in &roots {
        unregister(root.as_u32());
    }
}

/// Stops every process that carries `var` (`NAME=value`) in its environment, with what
/// they started. For an app Henia started whose programs may outlive their parents.
pub(crate) fn stop_with_env(var: &str) {
    let Some(system) = scan_with(true, false) else {
        return;
    };
    let marked: Vec<Pid> = system
        .processes()
        .iter()
        .filter(|(_, p)| p.environ().iter().any(|v| v.to_str() == Some(var)))
        .map(|(pid, _)| *pid)
        .collect();
    let candidates: Vec<_> = marked
        .iter()
        .flat_map(|pid| tree(&system, *pid).into_iter().rev())
        .collect();
    kill_candidates(&system, candidates);
    for pid in &marked {
        unregister(pid.as_u32());
    }
}

/// Does an owner marker name a Henia process that no longer runs?
fn owner_gone(system: &System, marker: &str) -> bool {
    let Some((pid, start)) = marker.split_once('-') else {
        return false;
    };
    let (Ok(pid), Ok(start)) = (pid.parse::<u32>(), start.parse::<u64>()) else {
        return false;
    };
    !running(system, Pid::from_u32(pid)).is_some_and(|p| p.start_time() == start)
}

/// Processes an earlier run left behind: they carry the marker of a Henia process that
/// has ended, or they are the built-in browser on this data folder's profile with no
/// running Henia behind them. Nothing else is ever listed.
fn orphan_pids(system: &System, data_dir: &Path) -> Vec<Pid> {
    let me = owner();
    // The embedded browser and the one that looks at the user's app.
    let profiles = ["browser-profile", "app-profile"]
        .map(|dir| format!("--user-data-dir={}", data_dir.join(dir).display()));
    let live_children: HashSet<u32> = lock(registry()).keys().copied().collect();
    let prefix = format!("{OWNER_VAR}=");
    let mut out = Vec::new();
    for (pid, process) in system.processes() {
        if pid.as_u32() == std::process::id() || live_children.contains(&pid.as_u32()) {
            continue;
        }
        let marker = process
            .environ()
            .iter()
            .filter_map(|v| v.to_str())
            .find_map(|v| v.strip_prefix(prefix.as_str()));
        let orphan = match marker {
            Some(marker) => marker != me && owner_gone(system, marker),
            None => process
                .cmd()
                .iter()
                .any(|a| a.to_str().is_some_and(|a| profiles.iter().any(|p| p == a))),
        };
        if orphan {
            out.push(*pid);
        }
    }
    out
}

pub fn orphans(data_dir: &Path) -> Vec<OrphanProcess> {
    let Some(system) = scan(true) else {
        return Vec::new();
    };
    let mut out: Vec<OrphanProcess> = orphan_pids(&system, data_dir)
        .into_iter()
        .filter_map(|pid| system.process(pid).map(|p| (pid, p)))
        .map(|(pid, p)| OrphanProcess {
            pid: pid.as_u32(),
            name: p.name().to_string_lossy().into_owned(),
            memory_bytes: p.memory(),
        })
        .collect();
    out.sort_by_key(|p| p.pid);
    out
}

/// Stops what `orphans` finds, trees included. Reports any selected processes still alive.
pub fn stop_orphans(data_dir: &Path) -> Result<Vec<OrphanProcess>, String> {
    let mut system = scan(true).ok_or("The process list could not be read.")?;
    let pids = orphan_pids(&system, data_dir);
    stop_selected_orphans(&mut system, &pids)
}

fn stop_selected_orphans(system: &mut System, pids: &[Pid]) -> Result<Vec<OrphanProcess>, String> {
    if pids.is_empty() {
        return Ok(Vec::new());
    }
    let started: HashMap<_, _> = pids
        .iter()
        .filter_map(|pid| system.process(*pid).map(|p| (*pid, p.start_time())))
        .collect();
    let candidates: Vec<_> = pids
        .iter()
        .flat_map(|pid| tree(system, *pid).into_iter().rev())
        .collect();
    kill_candidates(system, candidates);
    // Environment/command scans of the whole machine can be slow. Verify only the
    // selected identities, without rereading every process's environment a second time.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(pids),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        let mut left: Vec<_> = pids
            .iter()
            .filter_map(|pid| {
                let process = running(system, *pid)?;
                (started.get(pid) == Some(&process.start_time())).then(|| OrphanProcess {
                    pid: pid.as_u32(),
                    name: process.name().to_string_lossy().into_owned(),
                    memory_bytes: process.memory(),
                })
            })
            .collect();
        if left.is_empty() || std::time::Instant::now() >= deadline {
            left.sort_by_key(|p| p.pid);
            return Ok(left);
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use super::*;

    #[tokio::test]
    async fn a_changed_candidate_identity_is_never_killed() {
        let mut child = sleeper(None).spawn().unwrap();
        let pid = Pid::from_u32(child.id().unwrap());
        let system = scan(false).unwrap();
        let started = system.process(pid).unwrap().start_time();
        kill_identities(&[(pid, started + 1)]);
        let survived = child.try_wait().unwrap().is_none();
        let system = scan(false).unwrap();
        kill_tree(&system, pid);
        child.wait().await.unwrap();
        assert!(survived, "a PID belonging to another identity was killed");
    }

    #[test]
    fn detached_program_does_not_inherit_a_supervised_owner() {
        #[cfg(windows)]
        let mut command = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "if defined HENIA_OWNER (exit /b 1) else (exit /b 0)"]);
            c
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut c = std::process::Command::new("/bin/sh");
            c.args(["-c", "test -z \"$HENIA_OWNER\""]);
            c
        };
        command.env(OWNER_VAR, "previous-owner");
        hide_window_std(&mut command);
        #[cfg(windows)]
        let flags = CREATE_NO_WINDOW;
        #[cfg(not(windows))]
        let flags = 0;
        assert!(spawn_detached(&mut command, flags)
            .unwrap()
            .wait()
            .unwrap()
            .success());
    }

    #[tokio::test]
    async fn orphan_stop_verifies_only_selected_processes_and_preserves_others() {
        let mut selected = sleeper(Some("0-0")).spawn().unwrap();
        let mut other = sleeper(None).spawn().unwrap();
        let other_pid = Pid::from_u32(other.id().unwrap());
        let mut system = scan(false).unwrap();
        let selected_pid = Pid::from_u32(selected.id().unwrap());
        let result = stop_selected_orphans(&mut system, &[selected_pid]);
        let other_alive = other.try_wait().unwrap().is_none();
        let system = scan(false).unwrap();
        kill_tree(&system, selected_pid);
        kill_tree(&system, other_pid);
        selected.wait().await.unwrap();
        other.wait().await.unwrap();
        let left = result.unwrap();
        assert!(left.is_empty(), "the selected child must have exited");
        assert!(other_alive, "an unselected process was stopped");
    }

    #[test]
    fn resource_policy_preserves_explicit_worker_limits() {
        let mut command = tokio::process::Command::new("unused-test-command");
        hide_window(&mut command);
        command
            .env("CARGO_BUILD_JOBS", "7")
            .env_remove("RAYON_NUM_THREADS");
        supervise(&mut command);
        let env: HashMap<_, _> = command.as_std().get_envs().collect();
        assert_eq!(
            env.get(std::ffi::OsStr::new("CARGO_BUILD_JOBS"))
                .unwrap()
                .unwrap(),
            "7"
        );
        assert_eq!(
            env.get(std::ffi::OsStr::new("RAYON_NUM_THREADS")),
            Some(&None)
        );
        #[cfg(windows)]
        {
            let mut command = tokio::process::Command::new("unused-test-command");
            command.env("cargo_build_jobs", "9");
            supervise(&mut command);
            let limits: Vec<_> = command
                .as_std()
                .get_envs()
                .filter(|(key, _)| {
                    key.to_string_lossy()
                        .eq_ignore_ascii_case("CARGO_BUILD_JOBS")
                })
                .collect();
            assert_eq!(limits.len(), 1);
            assert_eq!(limits[0].1.unwrap(), "9");
        }
    }

    /// A shell that waits on a child of its own, so there is a tree of two.
    fn sleeper(owner: Option<&str>) -> tokio::process::Command {
        #[cfg(windows)]
        let mut command = {
            let mut c = tokio::process::Command::new("cmd");
            // Full paths: other tests in this process change PATH.
            c.args([
                "/C",
                r"%SystemRoot%\System32\PING.EXE -n 60 127.0.0.1 >NUL & exit",
            ]);
            c
        };
        #[cfg(not(windows))]
        let mut command = {
            let mut c = tokio::process::Command::new("/bin/sh");
            c.args(["-c", "/bin/sleep 60; true"]);
            c
        };
        hide_window(&mut command);
        command.kill_on_drop(true);
        if let Some(owner) = owner {
            command.env(OWNER_VAR, owner);
        }
        command
    }

    fn tree_of(pid: u32) -> Vec<Pid> {
        let system = scan(false).unwrap();
        tree(&system, Pid::from_u32(pid))
    }

    fn gone(pids: &[Pid]) -> bool {
        let system = scan(false).unwrap();
        pids.iter().all(|p| running(&system, *p).is_none())
    }

    fn wait_for(test: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if test() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[tokio::test]
    async fn stop_ends_the_whole_tree_and_refuses_other_pids() {
        let child = spawn(&mut sleeper(None), ProcessKind::Command, "test").unwrap();
        let pid = child.id().unwrap();
        assert!(
            wait_for(|| tree_of(pid).len() >= 2),
            "the grandchild did not start"
        );
        let all = tree_of(pid);
        assert!(list().iter().any(|p| p.pid == pid && p.processes >= 2));
        assert!(
            stop(std::process::id()).is_err(),
            "only Henia's children are stopped"
        );
        stop(pid).unwrap();
        assert!(wait_for(|| gone(&all)), "part of the tree is still running");
        assert!(!list().iter().any(|p| p.pid == pid));
    }

    #[tokio::test]
    async fn orphans_are_found_by_the_marker_of_an_ended_henia() {
        let data = tempfile::tempdir().unwrap();
        let mut left = sleeper(Some("4000000000-1")).spawn().unwrap();
        let mine = spawn(&mut sleeper(None), ProcessKind::Command, "live").unwrap();
        let (left_pid, mine_pid) = (left.id().unwrap(), mine.id().unwrap());
        assert!(wait_for(|| tree_of(left_pid).len() >= 2));
        let found = orphans(data.path());
        assert!(
            found.iter().any(|p| p.pid == left_pid),
            "the orphan was not found"
        );
        assert!(
            !found.iter().any(|p| p.pid == mine_pid),
            "a child of the running Henia is not an orphan"
        );
        // The whole tree, so no child outlives the test.
        let system = scan(false).unwrap();
        kill_tree(&system, Pid::from_u32(left_pid));
        let _ = left.wait().await;
        let _ = stop(mine_pid);
    }

    /// A command that starts something and ends: the child it leaves has no parent left.
    fn leaver(session: &str) -> tokio::process::Command {
        #[cfg(windows)]
        let mut command = crate::tools::shell_command(
            "Start-Process -WindowStyle Hidden \"$env:SystemRoot\\System32\\PING.EXE\" \
             -ArgumentList '-n 90 127.0.0.1'",
        );
        #[cfg(not(windows))]
        let mut command = crate::tools::shell_command("/bin/sleep 90 >/dev/null 2>&1 &");
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        for_session(&mut command, session);
        command
    }

    #[tokio::test]
    async fn what_a_finished_command_left_running_is_found_and_stopped() {
        let session = crate::new_id();
        let other = crate::new_id();
        let ids = HashSet::from([session.clone()]);
        let mut child = spawn(&mut leaver(&session), ProcessKind::Command, "shell").unwrap();
        let mut stranger = spawn(&mut leaver(&other), ProcessKind::Command, "shell").unwrap();
        let (shell, other_shell) = (child.id().unwrap(), stranger.id().unwrap());
        child.wait().await.unwrap();
        stranger.wait().await.unwrap();
        unregister(shell);
        unregister(other_shell);
        let found = left(&ids);
        let listed = list();
        let others = left(&HashSet::from([other.clone()]));
        let refused = stop(std::process::id());
        stop_left(&found.iter().collect::<Vec<_>>());
        let gone_now = wait_for(|| left(&ids).is_empty());
        let others_stayed = !left(&HashSet::from([other.clone()])).is_empty();
        stop_left(&others.iter().collect::<Vec<_>>());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(!session_tmp(&session).starts_with(std::env::temp_dir()));
            session_env(&session);
            let mode = std::fs::metadata(session_tmp(&session))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        let _ = std::fs::remove_dir_all(session_tmp(&session));
        let _ = std::fs::remove_dir_all(session_tmp(&other));
        assert!(!found.is_empty(), "the left child was not found");
        assert!(!found.iter().any(|p| others.iter().any(|o| o.pid == p.pid)));
        assert!(listed
            .iter()
            .any(|p| p.session_id.as_deref() == Some(session.as_str())));
        assert!(refused.is_err());
        assert!(gone_now, "the left child is still running");
        assert!(others_stayed, "another session's process was stopped");
    }

    #[test]
    fn the_users_own_browser_is_not_the_sessions_to_stop() {
        let temp = std::env::temp_dir().join("profile-x");
        let arg = |a: &str| std::ffi::OsString::from(a);
        assert!(users_program("chrome.exe", &[arg("chrome.exe")]));
        assert!(users_program("explorer.exe", &[]));
        assert!(!users_program("chrome.exe", &[arg("--headless=new")]));
        assert!(!users_program(
            "msedge",
            &[arg(&format!("--user-data-dir={}", temp.display()))]
        ));
        assert!(!users_program("node.exe", &[]));
        assert!(!in_temp(&std::env::temp_dir()));
        assert!(!in_temp(&temp.join("..").join("..")));
    }

    /// The owner's rule: the user never sees a console window flash. A `Command` that is
    /// built without `hide_window` or `creation_flags` close by fails this test.
    #[test]
    fn every_child_process_is_started_without_a_console_window() {
        let mut missing = Vec::new();
        check(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src").as_path(),
            &mut missing,
        );
        assert!(
            missing.is_empty(),
            "commands that can open a console window: {missing:#?}"
        );
    }

    fn check(dir: &Path, missing: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                check(&path, missing);
                continue;
            }
            if path.extension().is_none_or(|e| e != "rs") || path.ends_with("process.rs") {
                continue;
            }
            let text = fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, line) in lines.iter().enumerate() {
                if !line.contains("Command::new(") || line.trim_start().starts_with("//") {
                    continue;
                }
                // A function compiled only outside Windows has the attribute right above it.
                let unix_only = (0..i)
                    .rev()
                    .find(|&j| lines[j].contains("fn "))
                    .is_some_and(|f| {
                        lines[f.saturating_sub(3)..f]
                            .iter()
                            .any(|l| l.contains("cfg(not(windows))") || l.contains("cfg(unix)"))
                    });
                let hidden = lines[i..(i + 16).min(lines.len())]
                    .iter()
                    .any(|l| l.contains("hide_window") || l.contains("creation_flags("));
                if !hidden && !unix_only {
                    missing.push(format!("{}:{}", path.display(), i + 1));
                }
            }
        }
    }
}
