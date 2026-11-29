//! Isolated copies of a project, so that subagents, subsessions and attempts at one task
//! do not change the same folder.
//!
//! A git project gets a worktree on a new branch `henia/<id>`. A folder that is not a git
//! repository gets a plain copy that leaves out heavy folders (`node_modules`, `target`, see
//! `DelegationSettings::copy_skips`), with its history in a git folder of Henia's own next
//! to the copy, outside it. Either way the copy lives in the data folder, never inside the
//! project, and its session works with the copy as its project folder: every path check of
//! the tools, the permission modes and Auto mode then keeps it inside the copy.
//!
//! Both kinds are applied the same way: the state of the main folder right now (O), the
//! state the copy started from (base) and the copy's state (head) are merged with
//! `git merge-tree`, and only the files that differ between O and the result are written,
//! each one only if it is still as it was in O. The user's index, HEAD and branches are not
//! touched: the changes arrive as changes not yet committed. Needs git 2.40 or newer.

use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex, RwLock};

use henia_protocol::{
    ApplyOutcome, DiffFile, FileChange, Workspace, WorkspaceDiff, WorkspaceKind, WorkspaceStatus,
};

use crate::diagnostics::Diagnostics;
use crate::process::hide_window_std;
use crate::store::Store;
use crate::{lock, new_id, now_ms};

const RECORDS: &str = "workspaces";
const BRANCH_PREFIX: &str = "henia/";
/// The folder in the data folder that holds the copies.
pub const FOLDER: &str = "workspaces";
const MAX_PATCH_BYTES: usize = 400_000;
const MAX_COPY_FILES: u64 = 200_000;
const MAX_COPY_BYTES: u64 = 4 << 30;
const MIN_GIT: (u32, u32) = (2, 40);

/// A copy Henia made, by the project folder its session works in.
#[derive(Clone)]
struct Known {
    /// The project folder it was made from.
    origin: String,
    kind: WorkspaceKind,
    id: String,
    /// The copy's top folder.
    tree: PathBuf,
}

/// Every copy Henia knows, read by the permission rules and Auto mode. Paths are unique
/// (they hold a random id), so one map serves every `App` of the process.
static KNOWN: LazyLock<RwLock<HashMap<PathBuf, Known>>> = LazyLock::new(Default::default);
/// Read, change, write of the records.
static RECORDS_LOCK: Mutex<()> = Mutex::new(());
/// `git worktree add` and `remove` change files of the main repository.
pub(crate) static GIT_LOCK: Mutex<()> = Mutex::new(());

fn key(path: &str) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| PathBuf::from(path))
}

/// The project a copy was made from, for the copy's project folder. Permission rules and
/// delegation settings of a copy are those of its project.
pub fn origin_of(project: &str) -> Option<String> {
    KNOWN
        .read()
        .ok()?
        .get(&key(project))
        .map(|k| k.origin.clone())
}

/// For a git worktree Henia made: the main repository's top folder, when the copy's git
/// setup is still exactly as Henia made it. Auto mode then reads the main repository's git
/// settings instead of failing closed as it does for any linked worktree.
pub(crate) fn trusted_worktree_repo(project: &Path) -> Option<PathBuf> {
    let known = KNOWN
        .read()
        .ok()?
        .get(&key(&project.to_string_lossy()))?
        .clone();
    if known.kind != WorkspaceKind::GitWorktree {
        return None;
    }
    // Submodules have configs and hooks of their own.
    if known.tree.join(".gitmodules").exists() {
        return None;
    }
    let root = repo_root(Path::new(&known.origin)).ok()?;
    let admin = root.join(".git").join("worktrees").join(&known.id);
    if !admin.is_dir() || admin.join("config.worktree").exists() {
        return None;
    }
    // The copy's `.git` must still point at that folder.
    let pointer = fs::read_to_string(known.tree.join(".git")).ok()?;
    let target = pointer.trim().strip_prefix("gitdir:")?.trim();
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    same(Path::new(target), &admin).then_some(root)
}

fn remember(workspace: &Workspace) {
    if let Ok(mut known) = KNOWN.write() {
        known.insert(
            key(&workspace.path),
            Known {
                origin: workspace.origin_path.clone(),
                kind: workspace.kind,
                id: workspace.id.clone(),
                tree: tree_of(workspace),
            },
        );
    }
}

fn forget(workspace: &Workspace) {
    if let Ok(mut known) = KNOWN.write() {
        known.remove(&key(&workspace.path));
    }
}

/// After the data folder moved, or a folder moved by hand was opened, the records still
/// name the old place. A copy that is in this data folder's copies folder is used from
/// there: its record, and the sessions working in it, point there again. A git worktree's
/// links between it and its repository are mended by git.
pub(crate) fn rebase(store: &Store, data_dir: &Path) -> Result<(), String> {
    let root = data_dir.join(FOLDER);
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    {
        let _guard = lock(&RECORDS_LOCK);
        let mut all = records(store)?;
        for workspace in all.iter_mut() {
            let old = tree_of(workspace);
            let new = root.join(&workspace.id);
            if old == new || !new.is_dir() {
                continue;
            }
            let inside = Path::new(&workspace.path)
                .strip_prefix(&old)
                .map(Path::to_path_buf)
                .unwrap_or_default();
            workspace.path = new.join(inside).display().to_string();
            if workspace.kind == WorkspaceKind::GitWorktree {
                if let Ok(repo) = repo_root(Path::new(&workspace.origin_path)) {
                    let _guard = lock(&GIT_LOCK);
                    let git = Git::at(&repo, &root.join("no-hooks"));
                    let _ = git.run(&["worktree", "repair", &new.display().to_string()]);
                }
            }
            moved.push((old, new));
        }
        if moved.is_empty() {
            return Ok(());
        }
        store.set_json_setting(RECORDS, &all)?;
    }
    for mut info in store.load_sessions()? {
        let Some((old, new)) = moved
            .iter()
            .find(|(old, _)| Path::new(&info.project_path).starts_with(old))
        else {
            continue;
        };
        let inside = Path::new(&info.project_path)
            .strip_prefix(old)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        info.project_path = new.join(inside).display().to_string();
        if let Some((_, plan, _)) = store.load_session(&info.id)? {
            store.save_session(&info, &plan)?;
        }
    }
    Ok(())
}

/// Loads the records into the map read by permission rules and Auto mode.
pub(crate) fn load(store: &Store) -> Result<(), String> {
    for workspace in records(store)? {
        remember(&workspace);
    }
    Ok(())
}

pub fn records(store: &Store) -> Result<Vec<Workspace>, String> {
    Ok(store.json_setting(RECORDS)?.unwrap_or_default())
}

pub fn record(store: &Store, id: &str) -> Result<Workspace, String> {
    records(store)?
        .into_iter()
        .find(|w| w.id == id)
        .ok_or_else(|| "There is no such copy.".to_string())
}

/// Changes one record and saves it. `None` from `change` removes it.
pub(crate) fn update(
    store: &Store,
    id: &str,
    change: impl FnOnce(Workspace) -> Option<Workspace>,
) -> Result<Option<Workspace>, String> {
    let _guard = lock(&RECORDS_LOCK);
    let mut all = records(store)?;
    let Some(at) = all.iter().position(|w| w.id == id) else {
        return Err("There is no such copy.".into());
    };
    let changed = change(all.remove(at));
    if let Some(workspace) = &changed {
        all.insert(at, workspace.clone());
    }
    store.set_json_setting(RECORDS, &all)?;
    Ok(changed)
}

fn add_record(store: &Store, workspace: &Workspace) -> Result<(), String> {
    let _guard = lock(&RECORDS_LOCK);
    let mut all = records(store)?;
    all.push(workspace.clone());
    store.set_json_setting(RECORDS, &all)
}

/// The copy's top folder: the worktree or the plain copy. `path` may be a folder inside it
/// when the project is a folder inside its repository.
pub(crate) fn tree_of(workspace: &Workspace) -> PathBuf {
    let path = Path::new(&workspace.path);
    path.ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == workspace.id.as_str()))
        .unwrap_or(path)
        .to_path_buf()
}

/// The git folder of Henia's own that holds a plain copy's history.
fn private_git(tree: &Path) -> PathBuf {
    let name = tree
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    tree.with_file_name(format!("{name}.git"))
}

// ---------------------------------------------------------------------------------------
// Running git

/// One way to run git: in a repository's work tree, or with a separate git folder and work
/// tree, optionally with an index of its own.
#[derive(Clone)]
pub(crate) struct Git {
    work: PathBuf,
    git_dir: Option<PathBuf>,
    index: Option<PathBuf>,
    /// Points `core.hooksPath` at a folder that does not exist: Henia's own commits run no
    /// hooks of the repository.
    no_hooks: PathBuf,
    trace: Option<(Diagnostics, String)>,
}

impl Git {
    pub(crate) fn at(work: &Path, no_hooks: &Path) -> Self {
        Self {
            work: work.to_path_buf(),
            git_dir: None,
            index: None,
            no_hooks: no_hooks.to_path_buf(),
            trace: None,
        }
    }

    pub(crate) fn private(git_dir: &Path, work: &Path, no_hooks: &Path) -> Self {
        Self {
            git_dir: Some(git_dir.to_path_buf()),
            ..Self::at(work, no_hooks)
        }
    }

    pub(crate) fn with_index(&self, index: &Path) -> Self {
        Self {
            index: Some(index.to_path_buf()),
            ..self.clone()
        }
    }

    fn traced(mut self, diagnostics: &Diagnostics, context_id: &str) -> Self {
        self.trace = Some((diagnostics.clone(), context_id.to_owned()));
        self
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new("git");
        hide_window_std(&mut command);
        command.current_dir(&self.work);
        command.args([
            "-c",
            "core.quotepath=false",
            "-c",
            "core.fsmonitor=false",
            "-c",
        ]);
        command.arg(format!("core.hooksPath={}", self.no_hooks.display()));
        if let Some(git_dir) = &self.git_dir {
            command.arg("--git-dir").arg(git_dir);
            command.arg("--work-tree").arg(&self.work);
        }
        if let Some(index) = &self.index {
            command.env("GIT_INDEX_FILE", index);
        }
        for (name, value) in [
            ("GIT_AUTHOR_NAME", "Henia"),
            ("GIT_AUTHOR_EMAIL", "henia@localhost"),
            ("GIT_COMMITTER_NAME", "Henia"),
            ("GIT_COMMITTER_EMAIL", "henia@localhost"),
            ("GIT_TERMINAL_PROMPT", "0"),
        ] {
            command.env(name, value);
        }
        command.args(args);
        command
    }

    /// Exit code and output; an error only when git could not be started.
    pub(crate) fn output(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
    ) -> Result<(i32, Vec<u8>, String), String> {
        let action = match args.first().copied() {
            Some("status") => "git_status",
            Some("diff") if args.contains(&"--quiet") => "git_diff",
            Some("diff") => "git_names",
            _ => "git_other",
        };
        let step = |action| {
            self.trace
                .as_ref()
                .map(|(diagnostics, context)| diagnostics.step("workspace", action, Some(context)))
        };
        let mut operation = step(action);
        let mut command = self.command(args);
        command
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut spawning = step("git_spawn");
        let mut child = command.spawn().map_err(|e| {
            if let Some(span) = &mut spawning {
                span.io(&e);
            }
            if let Some(span) = &mut operation {
                span.io(&e);
            }
            format!("Cannot start git: {e}. Isolated copies need git.")
        })?;
        let pid = child.id();
        if let Some(span) = &mut spawning {
            span.process(pid);
            span.finish("ok");
        }
        if let Some(span) = &mut operation {
            span.process_id = Some(pid);
        }
        if let Some(input) = input {
            let mut stdin = child.stdin.take().ok_or("no stdin")?;
            let input = input.to_vec();
            // Written from another thread so a large output cannot block the input.
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            });
        }
        let mut waiting = step("git_wait");
        if let Some(span) = &mut waiting {
            span.process(pid);
        }
        let out = child.wait_with_output().map_err(|e| {
            if let Some(span) = &mut waiting {
                span.io(&e);
            }
            if let Some(span) = &mut operation {
                span.io(&e);
            }
            e.to_string()
        })?;
        let code = if out.status.success() {
            "ok"
        } else if args.first() == Some(&"diff")
            && args.contains(&"--quiet")
            && out.status.code() == Some(1)
        {
            "difference"
        } else {
            match crate::diagnostics::error_code(&String::from_utf8_lossy(&out.stderr)) {
                "other" => "process_exit",
                code => code,
            }
        };
        for span in [&mut waiting, &mut operation].into_iter().flatten() {
            span.exit_code = out.status.code().map(|code| code as u32);
            span.bytes = Some(out.stdout.len() as u64);
            span.finish(code);
        }
        Ok((
            out.status.code().unwrap_or(-1),
            out.stdout,
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }

    pub(crate) fn run_bytes(&self, args: &[&str], input: Option<&[u8]>) -> Result<Vec<u8>, String> {
        let (code, out, err) = self.output(args, input)?;
        if code != 0 {
            return Err(format!("git {} failed: {err}", args.first().unwrap_or(&"")));
        }
        Ok(out)
    }

    pub(crate) fn run(&self, args: &[&str]) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.run_bytes(args, None)?)
            .trim()
            .to_string())
    }

    /// Whether `git diff --quiet` and the like found a difference.
    pub(crate) fn differs(&self, args: &[&str]) -> Result<bool, String> {
        match self.output(args, None)? {
            (0, ..) => Ok(false),
            (1, ..) => Ok(true),
            (_, _, err) => Err(format!("git failed: {err}")),
        }
    }
}

fn git_version() -> Result<(u32, u32), String> {
    let mut command = Command::new("git");
    hide_window_std(&mut command);
    let out = command
        .arg("version")
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Isolated copies need git, and git was not found.".to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut numbers = text
        .split_whitespace()
        .nth(2)
        .unwrap_or_default()
        .split('.')
        .map(|n| n.parse::<u32>().unwrap_or(0));
    Ok((numbers.next().unwrap_or(0), numbers.next().unwrap_or(0)))
}

pub(crate) fn check_git() -> Result<(), String> {
    let version = git_version()?;
    if version < MIN_GIT {
        return Err(format!(
            "Isolated copies need git {}.{} or newer; this computer has {}.{}.",
            MIN_GIT.0, MIN_GIT.1, version.0, version.1
        ));
    }
    Ok(())
}

/// The top folder of the repository the folder is in.
pub(crate) fn repo_root(folder: &Path) -> Result<PathBuf, String> {
    let mut command = Command::new("git");
    hide_window_std(&mut command);
    let out = command
        .current_dir(folder)
        .args(["rev-parse", "--show-toplevel"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err("not a git repository".into());
    }
    Ok(PathBuf::from(String::from_utf8_lossy(&out.stdout).trim()))
}

/// The folder relative to the repository's top folder.
pub(crate) fn prefix_in(root: &Path, folder: &Path) -> PathBuf {
    match (root.canonicalize(), folder.canonicalize()) {
        (Ok(root), Ok(folder)) => folder
            .strip_prefix(&root)
            .map(Path::to_path_buf)
            .unwrap_or_default(),
        _ => PathBuf::new(),
    }
}

fn temp_file(root: &Path, what: &str) -> PathBuf {
    root.join(format!("{what}-{}.tmp", new_id()))
}

/// Commits the work tree as it is, untracked files included, without touching the real
/// index (`index` is a copy of it, or empty). `parent` is the commit it follows.
fn commit_state(
    git: &Git,
    index: &Path,
    parent: Option<&str>,
    message: &str,
) -> Result<String, String> {
    let git = git.with_index(index);
    git.run(&["add", "-A"])?;
    let tree = git.run(&["write-tree"])?;
    let mut args = vec!["commit-tree", tree.as_str(), "-m", message];
    if let Some(parent) = parent {
        args.extend(["-p", parent]);
    }
    git.run(&args)
}

/// The main folder's state right now as a commit, changes not yet committed included.
fn origin_state(workspace: &Workspace, scratch: &Path) -> Result<(Git, String), String> {
    let index = temp_file(scratch, "index");
    let result = (|| {
        let no_hooks = scratch.join("no-hooks");
        match workspace.kind {
            WorkspaceKind::GitWorktree => {
                let root = repo_root(Path::new(&workspace.origin_path))?;
                let git = Git::at(&root, &no_hooks);
                // A copy of the real index keeps git from reading every file again.
                let real = git.run(&["rev-parse", "--git-path", "index"])?;
                let real = root.join(real);
                if real.exists() {
                    fs::copy(&real, &index).map_err(|e| e.to_string())?;
                }
                let head = git.run(&["rev-parse", "--verify", "HEAD"])?;
                let state = commit_state(&git, &index, Some(&head), "Henia: the main folder")?;
                Ok((git, state))
            }
            WorkspaceKind::Copy => {
                let tree = tree_of(workspace);
                let git = Git::private(
                    &private_git(&tree),
                    Path::new(&workspace.origin_path),
                    &no_hooks,
                );
                git.with_index(&index)
                    .run(&["read-tree", &workspace.base_commit])?;
                leave_out_caches(
                    &git.with_index(&index),
                    &private_git(&tree),
                    Path::new(&workspace.origin_path),
                )?;
                let state = commit_state(
                    &git,
                    &index,
                    Some(&workspace.base_commit),
                    "Henia: the main folder",
                )?;
                Ok((git, state))
            }
        }
    })();
    let _ = fs::remove_file(&index);
    result
}

/// git in the copy.
/// git in the copy. The git folder is named explicitly, never read from the copy's `.git`
/// file: the agent in the copy could point that file at a repository whose settings start
/// programs.
pub(crate) fn copy_git(workspace: &Workspace, scratch: &Path) -> Result<Git, String> {
    copy_git_logged(workspace, scratch, None)
}

fn copy_git_logged(
    workspace: &Workspace,
    scratch: &Path,
    diagnostics: Option<&Diagnostics>,
) -> Result<Git, String> {
    let tree = tree_of(workspace);
    let no_hooks = scratch.join("no-hooks");
    let git = match workspace.kind {
        WorkspaceKind::GitWorktree => {
            let admin = match diagnostics {
                Some(diagnostics) => worktree_admin_logged(workspace, Some(diagnostics)),
                None => worktree_admin(workspace),
            }?;
            Git::private(&admin, &tree, &no_hooks)
        }
        WorkspaceKind::Copy => Git::private(&private_git(&tree), &tree, &no_hooks),
    };
    Ok(match diagnostics {
        Some(diagnostics) => git.traced(diagnostics, &workspace.id),
        None => git,
    })
}

/// The folder in the main repository where git keeps a worktree's own state.
fn worktree_admin(workspace: &Workspace) -> Result<PathBuf, String> {
    worktree_admin_logged(workspace, None)
}

fn worktree_admin_logged(
    workspace: &Workspace,
    diagnostics: Option<&Diagnostics>,
) -> Result<PathBuf, String> {
    let mut step = diagnostics.map(|d| d.step("workspace", "git_admin", Some(&workspace.id)));
    let mut command = Command::new("git");
    hide_window_std(&mut command);
    let out = command
        .current_dir(&workspace.origin_path)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if let Some(span) = &mut step {
                span.io(&e);
            }
            e.to_string()
        })?;
    if let Some(span) = &mut step {
        span.exit_code = out.status.code().map(|code| code as u32);
        span.bytes = Some(out.stdout.len() as u64);
        span.finish(if out.status.success() {
            "ok"
        } else {
            match crate::diagnostics::error_code(&String::from_utf8_lossy(&out.stderr)) {
                "other" => "process_exit",
                code => code,
            }
        });
    }
    if !out.status.success() {
        return Err(format!(
            "{} is no longer a git repository.",
            workspace.origin_path
        ));
    }
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    Ok(common.join("worktrees").join(&workspace.id))
}

// ---------------------------------------------------------------------------------------
// Making a copy

pub(crate) struct NewWorkspace<'a> {
    pub origin: &'a str,
    pub owner_session_id: &'a str,
    pub label: &'a str,
    pub carry_changes: bool,
    pub attempt_group_id: Option<&'a str>,
    pub copy_skips: &'a [String],
}

/// Makes the copy and records it. Blocking: git and file copies.
pub(crate) fn create(
    store: &Store,
    data_dir: &Path,
    new: NewWorkspace,
) -> Result<Workspace, String> {
    check_git()?;
    let origin = Path::new(new.origin);
    if !origin.is_dir() {
        return Err(format!("{} is not a folder.", origin.display()));
    }
    let root = data_dir.join(FOLDER);
    fs::create_dir_all(&root).map_err(|e| format!("Cannot create {}: {e}", root.display()))?;
    let id = new_id();
    let tree = root.join(&id);
    let no_hooks = root.join("no-hooks");
    let made = match repo_root(origin) {
        Ok(repo) => make_worktree(
            &repo,
            origin,
            &tree,
            &id,
            &no_hooks,
            new.carry_changes,
            &root,
        ),
        Err(_) => make_copy(origin, &tree, &no_hooks, new.copy_skips),
    };
    let (kind, path, branch, base) = match made {
        Ok(made) => made,
        Err(error) => {
            let _ = remove_folder(&tree);
            let _ = remove_folder(&private_git(&tree));
            return Err(error);
        }
    };
    let workspace = Workspace {
        id,
        kind,
        origin_path: origin.display().to_string(),
        path: path.display().to_string(),
        branch,
        base_commit: base,
        owner_session_id: new.owner_session_id.to_string(),
        session_id: None,
        attempt_group_id: new.attempt_group_id.map(str::to_string),
        label: new.label.to_string(),
        created_at: now_ms(),
        applied_at: None,
        applied_commit: None,
    };
    add_record(store, &workspace)?;
    remember(&workspace);
    Ok(workspace)
}

type Made = (WorkspaceKind, PathBuf, Option<String>, String);

fn make_worktree(
    repo: &Path,
    origin: &Path,
    tree: &Path,
    id: &str,
    no_hooks: &Path,
    carry_changes: bool,
    scratch: &Path,
) -> Result<Made, String> {
    let git = Git::at(repo, no_hooks);
    let head = git.run(&["rev-parse", "--verify", "HEAD"]).map_err(|_| {
        "The repository has no commit yet. Commit once, or let the child work in the shared folder."
            .to_string()
    })?;
    let base = if carry_changes {
        let probe = Workspace {
            id: id.into(),
            kind: WorkspaceKind::GitWorktree,
            origin_path: origin.display().to_string(),
            path: String::new(),
            branch: None,
            base_commit: head.clone(),
            owner_session_id: String::new(),
            session_id: None,
            attempt_group_id: None,
            label: String::new(),
            created_at: 0,
            applied_at: None,
            applied_commit: None,
        };
        origin_state(&probe, scratch)?.1
    } else {
        head
    };
    let branch = format!("{BRANCH_PREFIX}{id}");
    {
        let _guard = lock(&GIT_LOCK);
        git.run(&[
            "worktree",
            "add",
            "--quiet",
            "-b",
            &branch,
            &tree.display().to_string(),
            &base,
        ])?;
    }
    let path = tree.join(prefix_in(repo, origin));
    Ok((WorkspaceKind::GitWorktree, path, Some(branch), base))
}

fn make_copy(
    origin: &Path,
    tree: &Path,
    no_hooks: &Path,
    skips: &[String],
) -> Result<Made, String> {
    let mut counted = (0u64, 0u64);
    copy_folder(origin, tree, skips, &mut counted)?;
    let git_dir = private_git(tree);
    let mut init = Command::new("git");
    hide_window_std(&mut init);
    let out = init
        .args(["init", "--quiet", "--bare"])
        .arg(&git_dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "git init failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    // Bytes as they are on disk: no line ending changes, filters or attributes from the
    // folder, the user's settings or excludes.
    let git = Git::private(&git_dir, tree, no_hooks);
    for (name, value) in [
        ("core.autocrlf", "false"),
        ("core.safecrlf", "false"),
        ("core.symlinks", "false"),
        ("core.fsmonitor", "false"),
        ("gc.auto", "0"),
    ] {
        git.run(&["config", name, value])?;
    }
    let none = git_dir.join("info").join("none");
    git.run(&["config", "core.excludesFile", &none.display().to_string()])?;
    git.run(&["config", "core.attributesFile", &none.display().to_string()])?;
    fs::create_dir_all(git_dir.join("info")).map_err(|e| e.to_string())?;
    // The same folders are left out of every state: the copy, the base and the main folder.
    let exclude: String = skips.iter().map(|s| format!("{s}/\n")).collect();
    fs::write(git_dir.join("info").join("exclude"), exclude).map_err(|e| e.to_string())?;
    fs::write(
        git_dir.join("info").join("attributes"),
        "* -text -filter -ident -working-tree-encoding\n",
    )
    .map_err(|e| e.to_string())?;
    let index = git_dir.join("index");
    let base = commit_state(&git, &index, None, "Henia: the copy as made")?;
    git.run(&["update-ref", "HEAD", &base])?;
    Ok((WorkspaceKind::Copy, tree.to_path_buf(), None, base))
}

/// Copies files and folders, leaving out the skipped names and every link (a link is not
/// followed, so nothing outside the folder ends up in the copy).
fn copy_folder(
    from: &Path,
    to: &Path,
    skips: &[String],
    counted: &mut (u64, u64),
) -> Result<(), String> {
    fs::create_dir_all(to).map_err(|e| format!("Cannot create {}: {e}", to.display()))?;
    let entries = fs::read_dir(from).map_err(|e| format!("Cannot read {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_text = name.to_string_lossy();
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if meta.file_type().is_symlink() || is_reparse_point(&meta) {
            continue;
        }
        if meta.is_dir() {
            if name_text == ".git"
                || skips.iter().any(|s| s == name_text.as_ref())
                || is_cache(&entry.path())
            {
                continue;
            }
            copy_folder(&entry.path(), &to.join(&name), skips, counted)?;
        } else if meta.is_file() {
            counted.0 += 1;
            counted.1 += meta.len();
            if counted.0 > MAX_COPY_FILES || counted.1 > MAX_COPY_BYTES {
                return Err(format!(
                    "This folder is too large for a plain copy (more than {MAX_COPY_FILES} files or {} GB). \
                     Make it a git repository, add large folders to the copy skips, or let the child work \
                     in the shared folder.",
                    MAX_COPY_BYTES >> 30
                ));
            }
            fs::copy(entry.path(), to.join(&name))
                .map_err(|e| format!("Cannot copy {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn is_reparse_point(meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &fs::Metadata) -> bool {
    false
}

// ---------------------------------------------------------------------------------------
// State, diff

/// Commits whatever the copy holds that is not committed yet, and returns the copy's head.
/// Runs no hooks and leaves the copy clean.
pub(crate) fn snapshot(workspace: &Workspace, scratch: &Path) -> Result<String, String> {
    let git = copy_git(workspace, scratch)?;
    let head = git.run(&["rev-parse", "--verify", "HEAD"])?;
    let index = match workspace.kind {
        WorkspaceKind::GitWorktree => PathBuf::from(git.run(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index",
        ])?),
        WorkspaceKind::Copy => private_git(&tree_of(workspace)).join("index"),
    };
    let git = git.with_index(&index);
    if workspace.kind == WorkspaceKind::Copy {
        let tree = tree_of(workspace);
        leave_out_caches(&git, &private_git(&tree), &tree)?;
    }
    git.run(&["add", "-A"])?;
    if !git.differs(&["diff", "--cached", "--quiet", "HEAD"])? {
        return Ok(head);
    }
    let tree = git.run(&["write-tree"])?;
    let message = format!("Henia: changes of {}", workspace.label);
    let commit = git.run(&["commit-tree", &tree, "-p", &head, "-m", &message])?;
    git.run(&["update-ref", "HEAD", &commit, &head])?;
    Ok(commit)
}

pub(crate) fn diff(workspace: &Workspace, scratch: &Path) -> Result<WorkspaceDiff, String> {
    let head = snapshot(workspace, scratch)?;
    let git = copy_git(workspace, scratch)?;
    let base = workspace.base_commit.as_str();
    let range = [base, head.as_str()];
    let mut files = Vec::new();
    let status = git.run_bytes(
        &[
            &["diff", "--no-renames", "-z", "--name-status"][..],
            &range[..],
        ]
        .concat(),
        None,
    )?;
    let fields: Vec<String> = split_z(&status);
    let numstat = git.run_bytes(
        &[&["diff", "--no-renames", "-z", "--numstat"][..], &range[..]].concat(),
        None,
    )?;
    let mut counts: HashMap<String, (Option<u32>, Option<u32>)> = HashMap::new();
    let num_fields = split_z(&numstat);
    // `--numstat -z`: "<added>\t<deleted>\t<path>" per entry.
    for field in num_fields {
        let mut parts = field.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        counts.insert(path.to_string(), (add.parse().ok(), del.parse().ok()));
    }
    for pair in fields.chunks(2) {
        let [change, path] = pair else { continue };
        let change = match change.chars().next() {
            Some('A') => FileChange::Added,
            Some('D') => FileChange::Deleted,
            _ => FileChange::Modified,
        };
        let (insertions, deletions) = counts.get(path).copied().unwrap_or((None, None));
        files.push(DiffFile {
            path: path.clone(),
            change,
            insertions,
            deletions,
        });
    }
    let patch = git.run_bytes(
        &[
            &[
                "diff",
                "--no-renames",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
            ][..],
            &range[..],
        ]
        .concat(),
        None,
    )?;
    let truncated = patch.len() > MAX_PATCH_BYTES;
    let patch = String::from_utf8_lossy(&patch[..patch.len().min(MAX_PATCH_BYTES)]).to_string();
    Ok(WorkspaceDiff {
        workspace_id: workspace.id.clone(),
        insertions: files.iter().filter_map(|f| f.insertions).sum(),
        deletions: files.iter().filter_map(|f| f.deletions).sum(),
        files,
        patch,
        truncated,
    })
}

pub(crate) fn split_z(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect()
}

/// Whether the copy holds changes that applying has not brought over, and how many files it
/// changed against its start.
fn unapplied(workspace: &Workspace, scratch: &Path) -> Result<(bool, u32), String> {
    unapplied_logged(workspace, scratch, None)
}

fn unapplied_logged(
    workspace: &Workspace,
    scratch: &Path,
    diagnostics: Option<&Diagnostics>,
) -> Result<(bool, u32), String> {
    let git = copy_git_logged(workspace, scratch, diagnostics)?;
    if workspace.kind == WorkspaceKind::Copy {
        let tree = tree_of(workspace);
        let index = private_git(&tree).join("index");
        leave_out_caches(&git.with_index(&index), &private_git(&tree), &tree)?;
    }
    let dirty = !git
        .run_bytes(
            &["status", "--porcelain", "-z", "--untracked-files=all"],
            None,
        )?
        .is_empty();
    let reference = workspace
        .applied_commit
        .as_deref()
        .unwrap_or(&workspace.base_commit);
    let committed = git.differs(&["diff", "--quiet", reference, "HEAD"])?;
    let changed = split_z(&git.run_bytes(
        &["diff", "--name-only", "-z", &workspace.base_commit, "HEAD"],
        None,
    )?)
    .len()
        + split_z(&git.run_bytes(
            &["status", "--porcelain", "-z", "--untracked-files=all"],
            None,
        )?)
        .len();
    Ok((dirty || committed, changed as u32))
}

pub(crate) fn status(workspace: Workspace, orphan: bool, scratch: &Path) -> WorkspaceStatus {
    status_logged(workspace, orphan, scratch, None)
}

pub(crate) fn status_logged(
    workspace: Workspace,
    orphan: bool,
    scratch: &Path,
    diagnostics: Option<&Diagnostics>,
) -> WorkspaceStatus {
    let mut step = diagnostics.map(|d| d.step("workspace", "status", Some(&workspace.id)));
    let mut exists_step = diagnostics.map(|d| d.step("workspace", "exists", Some(&workspace.id)));
    let exists = tree_of(&workspace).is_dir();
    if let Some(span) = &mut exists_step {
        span.finish(if exists { "ok" } else { "unavailable" });
    }
    // When git cannot tell, the copy counts as holding changes: nothing is deleted by mistake.
    let (unapplied, changed_files) = if exists {
        let result = unapplied_logged(&workspace, scratch, diagnostics);
        if let Some(span) = &mut step {
            span.result(&result);
        }
        result.unwrap_or((true, 0))
    } else {
        if let Some(span) = &mut step {
            span.finish("ok");
        }
        (false, 0)
    };
    WorkspaceStatus {
        workspace,
        exists,
        unapplied,
        changed_files,
        orphan,
    }
}

// ---------------------------------------------------------------------------------------
// Applying

/// Brings the copy's changes into the main folder. See the module comment.
pub(crate) fn apply(
    store: &Store,
    workspace: &Workspace,
    with_conflicts: bool,
    scratch: &Path,
) -> Result<ApplyOutcome, String> {
    check_git()?;
    let head = snapshot(workspace, scratch)?;
    let (git, state) = origin_state(workspace, scratch)?;
    let merge_base = format!("--merge-base={}", workspace.base_commit);
    let (code, out, err) = git.output(
        &[
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
            &merge_base,
            &state,
            &head,
        ],
        None,
    )?;
    if code > 1 {
        return Err(format!("git merge-tree failed: {err}"));
    }
    let mut fields = split_z(&out).into_iter();
    let result = fields.next().ok_or("git merge-tree gave no result")?;
    let mut conflicts: Vec<String> = fields.collect();
    conflicts.sort();
    conflicts.dedup();
    if code == 1 && !with_conflicts {
        return Ok(ApplyOutcome::Conflicts { files: conflicts });
    }
    // Raw entries ":<old mode> <new mode> <old blob> <new blob> <status>\0<path>\0".
    let raw = git.run_bytes(
        &["diff-tree", "-r", "-z", "--no-renames", &state, &result],
        None,
    )?;
    let fields = split_z(&raw);
    let mut changes = Vec::new();
    for pair in fields.chunks(2) {
        let [meta, path] = pair else { continue };
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        if parts.len() < 5 {
            continue;
        }
        changes.push((
            path.clone(),
            parts[2].to_string(),
            parts[4].starts_with('D'),
        ));
    }
    let root = git.work.clone();
    // A file changed in the main folder after O was taken is left as it is.
    let existing: Vec<&(String, String, bool)> = changes
        .iter()
        .filter(|(path, ..)| root.join(path).is_file())
        .collect();
    let input: String = existing.iter().map(|(p, ..)| format!("{p}\n")).collect();
    let hashes = if existing.is_empty() {
        Vec::new()
    } else {
        String::from_utf8_lossy(
            &git.run_bytes(&["hash-object", "--stdin-paths"], Some(input.as_bytes()))?,
        )
        .lines()
        .map(str::to_string)
        .collect()
    };
    let on_disk: HashMap<&str, &str> = existing
        .iter()
        .map(|(p, ..)| p.as_str())
        .zip(hashes.iter().map(String::as_str))
        .collect();
    let mut written = Vec::new();
    let mut skipped = Vec::new();
    let mut to_checkout = Vec::new();
    for (path, old, deleted) in &changes {
        let unchanged = match on_disk.get(path.as_str()) {
            Some(hash) => hash == old,
            None => old.chars().all(|c| c == '0'),
        };
        if !unchanged {
            skipped.push(path.clone());
            continue;
        }
        if *deleted {
            fs::remove_file(root.join(path)).map_err(|e| format!("Cannot delete {path}: {e}"))?;
            written.push(path.clone());
        } else {
            to_checkout.push(path.clone());
        }
    }
    if !to_checkout.is_empty() {
        // Written by git, so line endings and filters are those of a normal checkout.
        let index = temp_file(scratch, "index");
        let written_out = (|| {
            let git = git.with_index(&index);
            git.run(&["read-tree", &result])?;
            let paths: String = to_checkout.iter().map(|p| format!("{p}\0")).collect();
            git.run_bytes(
                &["checkout-index", "-f", "-z", "--stdin"],
                Some(paths.as_bytes()),
            )
        })();
        let _ = fs::remove_file(&index);
        written_out?;
        written.extend(to_checkout);
    }
    conflicts.retain(|c| !skipped.contains(c));
    let applied_at = now_ms();
    update(store, &workspace.id, |mut w| {
        w.applied_at = Some(applied_at);
        w.applied_commit = Some(head.clone());
        Some(w)
    })?;
    written.sort();
    Ok(ApplyOutcome::Applied {
        files: written,
        conflicts: if code == 1 { conflicts } else { Vec::new() },
        skipped,
    })
}

// ---------------------------------------------------------------------------------------
// Build output: caches, sizes, cleaning

/// A folder tools mark as a cache they can make again: cargo's `target` (whatever it is
/// named), and others that follow https://bford.info/cachedir/.
fn is_cache(folder: &Path) -> bool {
    folder.join("CACHEDIR.TAG").is_file()
}

/// The folders of a plain copy git leaves out: the copy skips, written as `name/` lines.
fn skip_names(git_dir: &Path) -> Vec<String> {
    fs::read_to_string(git_dir.join("info").join("exclude"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.starts_with('/') && !l.starts_with('#'))
        .filter_map(|l| l.strip_suffix('/'))
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect()
}

/// The folders under `root` (relative, with `/`) for which `pick` says yes. Git folders,
/// links and the folders picked are not entered, nor those `skip` names.
fn find_folders(
    root: &Path,
    skip: &dyn Fn(&str) -> bool,
    pick: &dyn Fn(&Path, &str) -> bool,
) -> Vec<String> {
    fn walk(
        folder: &Path,
        rel: &str,
        skip: &dyn Fn(&str) -> bool,
        pick: &dyn Fn(&Path, &str) -> bool,
        found: &mut Vec<String>,
    ) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(meta) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if !meta.is_dir() || meta.file_type().is_symlink() || is_reparse_point(&meta) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if name == ".git" || skip(&name) {
                continue;
            }
            let path = format!("{rel}{name}");
            if pick(&entry.path(), &name) {
                found.push(path);
            } else {
                walk(&entry.path(), &format!("{path}/"), skip, pick, found);
            }
        }
    }
    let mut found = Vec::new();
    walk(root, "", skip, pick, &mut found);
    found.sort();
    found
}

/// Cache folders under `root` outside the skipped names.
fn find_caches(root: &Path, skips: &[String]) -> Vec<String> {
    find_folders(root, &|name| skips.iter().any(|s| s == name), &|path, _| {
        is_cache(path)
    })
}

/// Keeps the build output a plain copy's tools made (a `target` under another name, say)
/// out of its history: such folders are written to its excludes as they appear, and one an
/// earlier snapshot took in is dropped from the index, so it leaves the next one. Without
/// this every snapshot stored gigabytes of build files, and the copy counted as changed.
fn leave_out_caches(git: &Git, git_dir: &Path, work: &Path) -> Result<(), String> {
    let caches = find_caches(work, &skip_names(git_dir));
    if caches.is_empty() {
        return Ok(());
    }
    let file = git_dir.join("info").join("exclude");
    let text = fs::read_to_string(&file).unwrap_or_default();
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let new: Vec<String> = caches
        .iter()
        .map(|c| format!("/{c}/"))
        .filter(|l| !lines.contains(l))
        .collect();
    if new.is_empty() {
        return Ok(());
    }
    lines.extend(new);
    fs::write(&file, format!("{}\n", lines.join("\n"))).map_err(|e| e.to_string())?;
    let mut args = vec!["rm", "-r", "-q", "--cached", "--ignore-unmatch", "--"];
    args.extend(caches.iter().map(String::as_str));
    git.run(&args).map(|_| ())
}

/// Sizes of one copy, in bytes.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sizes {
    /// Everything in the copy's folder, build output included.
    pub total: u64,
    /// Build output that cleaning removes: made again by the next build.
    pub build: u64,
    /// The copy's own history next to it (plain copies only).
    pub history: u64,
}

pub(crate) fn folder_bytes(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    fs::read_dir(path)
        .map(|entries| entries.flatten().map(|e| folder_bytes(&e.path())).sum())
        .unwrap_or(0)
}

/// The folders cleaning removes from a copy, absolute. In a plain copy: the skipped names
/// and the caches, which git leaves out of every state, so nothing applying would bring
/// over is lost. In a git worktree: the same, but only those git ignores, so no tracked
/// file goes.
fn build_folders(workspace: &Workspace, scratch: &Path) -> Vec<PathBuf> {
    let tree = tree_of(workspace);
    let skips = match workspace.kind {
        WorkspaceKind::Copy => skip_names(&private_git(&tree)),
        WorkspaceKind::GitWorktree => henia_protocol::default_copy_skips(),
    };
    let mut found = find_folders(&tree, &|_| false, &|path, name| {
        is_cache(path) || skips.iter().any(|s| s == name)
    });
    if workspace.kind == WorkspaceKind::GitWorktree && !found.is_empty() {
        let Ok(git) = copy_git(workspace, scratch) else {
            return Vec::new();
        };
        let input: String = found.iter().map(|f| format!("{f}/\n")).collect();
        let ignored = git
            .output(&["check-ignore", "--stdin"], Some(input.as_bytes()))
            .map(|(_, out, _)| out)
            .unwrap_or_default();
        let ignored: Vec<String> = String::from_utf8_lossy(&ignored)
            .lines()
            .map(|l| l.trim_end_matches('/').to_string())
            .collect();
        found.retain(|f| ignored.contains(f));
    }
    found.into_iter().map(|f| tree.join(f)).collect()
}

pub(crate) fn sizes(workspace: &Workspace, scratch: &Path) -> Sizes {
    let tree = tree_of(workspace);
    if !tree.is_dir() {
        return Sizes::default();
    }
    let build = build_folders(workspace, scratch)
        .iter()
        .map(|f| folder_bytes(f))
        .sum();
    let history = match workspace.kind {
        WorkspaceKind::Copy => folder_bytes(&private_git(&tree)),
        WorkspaceKind::GitWorktree => 0,
    };
    Sizes {
        total: folder_bytes(&tree),
        build,
        history,
    }
}

/// The copy holds build output that `clean_build` would remove.
pub(crate) fn has_build_output(workspace: &Workspace, scratch: &Path) -> bool {
    !build_folders(workspace, scratch).is_empty()
}

/// Removes the build output of a copy (see `build_folders`) and packs its history.
/// Returns the bytes freed.
pub(crate) fn clean_build(workspace: &Workspace, scratch: &Path) -> Result<u64, String> {
    let mut freed = 0;
    for folder in build_folders(workspace, scratch) {
        let bytes = folder_bytes(&folder);
        remove_folder(&folder)?;
        freed += bytes;
    }
    let tree = tree_of(workspace);
    if workspace.kind == WorkspaceKind::Copy && tree.is_dir() {
        // Snapshots that took build output in left it in the history: the next snapshot
        // drops it, and packing then lets its objects go.
        snapshot(workspace, scratch)?;
        let git_dir = private_git(&tree);
        let before = folder_bytes(&git_dir);
        let git = Git::private(&git_dir, &tree, &scratch.join("no-hooks"));
        if git
            .run(&["reflog", "expire", "--expire=now", "--all"])
            .and_then(|_| git.run(&["gc", "--quiet", "--prune=now"]))
            .is_ok()
        {
            freed += before.saturating_sub(folder_bytes(&git_dir));
        }
    }
    Ok(freed)
}

// ---------------------------------------------------------------------------------------
// Deleting, leftovers

/// Deletes the copy. A copy holding changes not applied needs `force`. The branch of a
/// worktree stays when it was applied, so its history is kept.
pub(crate) fn delete(
    store: &Store,
    workspace: &Workspace,
    force: bool,
    scratch: &Path,
) -> Result<(), String> {
    let tree = tree_of(workspace);
    if !force && tree.is_dir() && unapplied(workspace, scratch).unwrap_or((true, 0)).0 {
        return Err(format!(
            "\"{}\" holds changes that were not applied. Delete it anyway only if they are not needed.",
            workspace.label
        ));
    }
    let no_hooks = scratch.join("no-hooks");
    match workspace.kind {
        WorkspaceKind::GitWorktree => {
            let repo = repo_root(Path::new(&workspace.origin_path)).ok();
            let _guard = lock(&GIT_LOCK);
            if let Some(repo) = &repo {
                let git = Git::at(repo, &no_hooks);
                let _ = git.run(&["worktree", "remove", "--force", &tree.display().to_string()]);
            }
            remove_folder(&tree)?;
            if let Some(repo) = &repo {
                let git = Git::at(repo, &no_hooks);
                let _ = git.run(&["worktree", "prune"]);
                // A branch that was applied keeps its history; one with commits never
                // applied goes only when the user said so.
                if let (Some(branch), None) = (&workspace.branch, &workspace.applied_commit) {
                    let empty = git
                        .run(&["rev-parse", "--verify", branch])
                        .is_ok_and(|tip| tip == workspace.base_commit);
                    if force || empty {
                        let _ = git.run(&["branch", "-D", branch]);
                    }
                }
            }
        }
        WorkspaceKind::Copy => {
            remove_folder(&tree)?;
            remove_folder(&private_git(&tree))?;
        }
    }
    forget(workspace);
    update(store, &workspace.id, |_| None)?;
    Ok(())
}

/// Removes a folder and everything in it. On Windows read-only files (git objects) are
/// made writable first. Files in use are reported, not skipped silently.
pub(crate) fn remove_folder(path: &Path) -> Result<(), String> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    if fs::remove_dir_all(path).is_ok() {
        return Ok(());
    }
    make_writable(path);
    fs::remove_dir_all(path).map_err(|e| {
        format!(
            "Some files in {} could not be deleted ({e}). A program may still use them; try again \
             when it has ended.",
            path.display()
        )
    })
}

fn make_writable(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                make_writable(&entry.path());
            }
        }
    }
    let mut permissions = meta.permissions();
    if permissions.readonly() {
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// Copies left over: a record whose session or folder is gone, and folders in the copies
/// folder that no record knows. A folder Henia does not know counts as holding changes.
/// `finished`: copies of attempt groups that were applied or discarded; they count as left
/// over when they hold no changes.
pub(crate) fn orphans(
    store: &Store,
    data_dir: &Path,
    finished: &[String],
) -> Result<Vec<WorkspaceStatus>, String> {
    let sessions: Vec<String> = store.load_sessions()?.into_iter().map(|s| s.id).collect();
    let root = data_dir.join(FOLDER);
    let all = records(store)?;
    let mut found = Vec::new();
    for workspace in &all {
        let gone = !sessions.contains(&workspace.owner_session_id)
            || workspace
                .session_id
                .as_ref()
                .is_some_and(|s| !sessions.contains(s));
        if gone || !tree_of(workspace).is_dir() {
            found.push(status(workspace.clone(), true, &root));
        } else if finished.contains(&workspace.id) {
            let done = status(workspace.clone(), true, &root);
            if !done.unapplied {
                found.push(done);
            }
        }
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let id = name.strip_suffix(".git").unwrap_or(&name);
            if name == "no-hooks" || name.ends_with(".tmp") || !entry.path().is_dir() {
                continue;
            }
            if all.iter().any(|w| w.id == id) || (name.ends_with(".git") && root.join(id).exists())
            {
                continue;
            }
            found.push(WorkspaceStatus {
                workspace: unknown(&root, &name),
                exists: true,
                unapplied: true,
                changed_files: 0,
                orphan: true,
            });
        }
    }
    Ok(found)
}

fn unknown(root: &Path, name: &str) -> Workspace {
    Workspace {
        id: name.to_string(),
        kind: WorkspaceKind::Copy,
        origin_path: String::new(),
        path: root.join(name).display().to_string(),
        branch: None,
        base_commit: String::new(),
        owner_session_id: String::new(),
        session_id: None,
        attempt_group_id: None,
        label: name.to_string(),
        created_at: 0,
        applied_at: None,
        applied_commit: None,
    }
}

/// Deletes the leftovers that hold no changes; the others are kept. Returns both by id.
pub(crate) fn clean_orphans(
    store: &Store,
    data_dir: &Path,
    finished: &[String],
) -> Result<(Vec<String>, Vec<String>), String> {
    let root = data_dir.join(FOLDER);
    let mut deleted = Vec::new();
    let mut kept = Vec::new();
    for found in orphans(store, data_dir, finished)? {
        let id = found.workspace.id.clone();
        if found.unapplied {
            kept.push(id);
            continue;
        }
        match delete(store, &found.workspace, false, &root) {
            Ok(()) => deleted.push(id),
            Err(_) => kept.push(id),
        }
    }
    Ok((deleted, kept))
}

/// Deletes a folder in the copies folder that no record knows: only on the user's request.
pub(crate) fn delete_unknown(store: &Store, data_dir: &Path, name: &str) -> Result<(), String> {
    let root = data_dir.join(FOLDER);
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("There is no such copy.".into());
    }
    let id = name.strip_suffix(".git").unwrap_or(name);
    if records(store)?.iter().any(|w| w.id == id) || !root.join(name).is_dir() {
        return Err("There is no such copy.".into());
    }
    remove_folder(&root.join(name))?;
    remove_folder(&root.join(format!("{id}.git")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_is_the_folder_named_after_the_id() {
        let mut workspace = unknown(Path::new("/data/workspaces"), "abc");
        workspace.path = "/data/workspaces/abc/apps/ui".into();
        assert_eq!(tree_of(&workspace), PathBuf::from("/data/workspaces/abc"));
        assert_eq!(
            private_git(Path::new("/data/workspaces/abc")),
            PathBuf::from("/data/workspaces/abc.git")
        );
    }

    /// A plain copy of `origin` in `data`, as `create` records it.
    fn plain_copy(origin: &Path, data: &Path) -> Workspace {
        let root = data.join(FOLDER);
        fs::create_dir_all(&root).unwrap();
        let tree = root.join("c1");
        let (kind, path, branch, base) = make_copy(
            origin,
            &tree,
            &root.join("no-hooks"),
            &henia_protocol::default_copy_skips(),
        )
        .unwrap();
        let mut workspace = unknown(&root, "c1");
        workspace.kind = kind;
        workspace.path = path.display().to_string();
        workspace.branch = branch;
        workspace.base_commit = base;
        workspace.origin_path = origin.display().to_string();
        workspace
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn tracked(workspace: &Workspace, scratch: &Path) -> Vec<String> {
        let git = copy_git(workspace, scratch).unwrap();
        split_z(
            &git.run_bytes(&["ls-tree", "-r", "-z", "--name-only", "HEAD"], None)
                .unwrap(),
        )
    }

    #[test]
    fn a_plain_copy_leaves_cache_folders_out() {
        let origin = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        write(&origin.path().join("src/main.rs"), "fn main() {}");
        // A cargo target dir under another name: only its tag says what it is.
        write(
            &origin.path().join("media-target/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        );
        write(&origin.path().join("media-target/debug/app.exe"), "binary");
        let workspace = plain_copy(origin.path(), data.path());
        let tree = tree_of(&workspace);
        assert!(tree.join("src/main.rs").is_file());
        assert!(!tree.join("media-target").exists());
    }

    #[test]
    fn build_output_made_in_a_copy_stays_out_of_its_history_and_is_cleaned() {
        let origin = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        write(&origin.path().join("src/main.rs"), "fn main() {}");
        let workspace = plain_copy(origin.path(), data.path());
        let scratch = data.path().join(FOLDER);
        let tree = tree_of(&workspace);
        // What an agent's build leaves in the copy.
        write(
            &tree.join("media-target/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        );
        write(&tree.join("media-target/debug/app.exe"), &"x".repeat(5000));
        write(
            &tree.join("ui/node_modules/pkg/index.js"),
            &"y".repeat(3000),
        );
        assert_eq!(unapplied(&workspace, &scratch).unwrap(), (false, 0));
        snapshot(&workspace, &scratch).unwrap();
        assert_eq!(
            tracked(&workspace, &scratch),
            vec!["src/main.rs".to_string()]
        );

        let sizes = sizes(&workspace, &scratch);
        assert!(sizes.build >= 8000, "{sizes:?}");
        assert!(sizes.total >= sizes.build + 12);
        assert!(sizes.history > 0);
        // The work itself stays: an edit made in the copy is still there to apply.
        write(&tree.join("src/main.rs"), "fn main() { println!(); }");
        let freed = clean_build(&workspace, &scratch).unwrap();
        assert!(freed >= 8000);
        assert!(!tree.join("media-target").exists());
        assert!(!tree.join("ui/node_modules").exists());
        assert_eq!(
            fs::read_to_string(tree.join("src/main.rs")).unwrap(),
            "fn main() { println!(); }"
        );
        assert!(unapplied(&workspace, &scratch).unwrap().0);
    }

    #[test]
    fn a_cache_an_older_snapshot_took_in_leaves_the_next_one() {
        let origin = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        write(&origin.path().join("a.txt"), "a");
        let workspace = plain_copy(origin.path(), data.path());
        let scratch = data.path().join(FOLDER);
        let tree = tree_of(&workspace);
        // Before the fix nothing marked it: the snapshot stored it.
        write(&tree.join("out/big.bin"), "build");
        snapshot(&workspace, &scratch).unwrap();
        assert!(tracked(&workspace, &scratch).contains(&"out/big.bin".to_string()));
        write(
            &tree.join("out/CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        );
        snapshot(&workspace, &scratch).unwrap();
        assert_eq!(tracked(&workspace, &scratch), vec!["a.txt".to_string()]);
        assert!(tree.join("out/big.bin").is_file());
    }

    #[test]
    fn git_is_new_enough_here() {
        assert!(git_version().unwrap() >= (2, 0));
    }
}
