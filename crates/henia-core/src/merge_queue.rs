//! The merge queue: the branches of isolated copies, merged into their target branch one
//! at a time, the way a careful person merges the work of parallel sessions.
//!
//! Every merge happens in a worktree of Henia's own (`merge/<repo>` in the data folder),
//! never in the user's folder: the two branches are merged with `git merge-tree`, the result
//! is written there, conflicts only in generated files (lockfiles, files the project
//! declares in `.henia/merge.json`) are made again by their command, and the project's
//! verify command runs. Green: a two-parent merge commit lands on the target branch, as a
//! fast-forward of the folder where that branch is checked out (git refuses when it would
//! overwrite changes there) or as a moved ref. Red: that item stops, the others go on.
//! Conflicts in source files wait for the user's decision: the agent resolves them through
//! its `merge_queue` tool, or the user resolves the markers in the copy.
//!
//! `.henia/merge.json` is read from the target branch, never from the branch being merged:
//! the agent in the copy could otherwise choose the commands the queue runs. Nothing is
//! ever pushed.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use globset::{Glob, GlobMatcher};
use henia_protocol::{
    CheckResult, Command, Delivery, EngineKind, Event, MergeItem, MergeQueuedBy, MergeResolver,
    MergeState, ResponseData, SessionInfo, SessionState, TurnEnd, Workspace, WorkspaceKind,
};
use henia_provider::ToolDef;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::app::Shared;
use crate::store::Store;
use crate::workspace::{self, Git};
use crate::{lock, new_id, usage};

pub const NAME: &str = "merge_queue";
const ITEMS: &str = "merge_queue";
const AUTO: &str = "merge_auto";
const FOLDER: &str = "merge";
const MARKER: &str = "<<<<<<< ";
const LOG_LINES: usize = 60;
const DEFAULT_TIMEOUT_MINUTES: u64 = 30;
/// A target that moved while an item was verified: tried again this many times.
const MOVED_RETRIES: u32 = 2;
const HUNK_CHARS: usize = 6_000;
const PROMPT_CHARS: usize = 24_000;

static ITEMS_LOCK: Mutex<()> = Mutex::new(());
/// Repositories whose queue has a worker running.
static WORKING: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

// ---------------------------------------------------------------------------------------
// Records

pub(crate) fn items(store: &Store) -> Result<Vec<MergeItem>, String> {
    Ok(store.json_setting(ITEMS)?.unwrap_or_default())
}

fn item(store: &Store, id: &str) -> Result<MergeItem, String> {
    items(store)?
        .into_iter()
        .find(|i| i.id == id)
        .ok_or_else(|| "There is no such item in the merge queue.".to_string())
}

/// Changes one item and saves it. `None` from `change` removes it.
fn update(
    store: &Store,
    id: &str,
    change: impl FnOnce(MergeItem) -> Option<MergeItem>,
) -> Result<Option<MergeItem>, String> {
    let _guard = lock(&ITEMS_LOCK);
    let mut all = items(store)?;
    let Some(at) = all.iter().position(|i| i.id == id) else {
        return Err("There is no such item in the merge queue.".into());
    };
    let changed = change(all.remove(at));
    if let Some(item) = &changed {
        all.insert(at, item.clone());
    }
    store.set_json_setting(ITEMS, &all)?;
    Ok(changed)
}

fn note(item: &mut MergeItem, line: impl Into<String>) {
    item.log.push(line.into());
    let extra = item.log.len().saturating_sub(LOG_LINES);
    item.log.drain(..extra);
}

/// Resolved contents the agent gave for an item's conflicts.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Resolved {
    path: String,
    content: String,
}

fn resolutions_key(id: &str) -> String {
    format!("merge_resolution:{id}")
}

fn resolutions(store: &Store, id: &str) -> Vec<Resolved> {
    store
        .json_setting(&resolutions_key(id))
        .ok()
        .flatten()
        .unwrap_or_default()
}

/// Deleted sessions leave the queue: their items that are not being merged now, and the
/// automatic merge setting.
pub(crate) fn forget_sessions(
    store: &Store,
    ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let _guard = lock(&ITEMS_LOCK);
    let mut all = items(store)?;
    let before = all.len();
    all.retain(|i| {
        let theirs = ids.contains(&i.owner_session_id)
            || i.session_id.as_ref().is_some_and(|s| ids.contains(s));
        !theirs || merging(i)
    });
    if all.len() != before {
        store.set_json_setting(ITEMS, &all)?;
    }
    let mut auto = auto_sessions(store);
    let count = auto.len();
    auto.retain(|s| !ids.contains(s));
    if auto.len() != count {
        store.set_json_setting(AUTO, &auto)?;
    }
    Ok(())
}

/// The item is being merged or checked right now.
pub(crate) fn merging(item: &MergeItem) -> bool {
    matches!(item.state, MergeState::Merging | MergeState::Verifying)
}

fn auto_sessions(store: &Store) -> Vec<String> {
    store.json_setting(AUTO).ok().flatten().unwrap_or_default()
}

pub(crate) fn auto_enabled(store: &Store, session_id: &str) -> bool {
    auto_sessions(store).iter().any(|s| s == session_id)
}

fn publish(shared: &Shared, item: &MergeItem) {
    let _ = shared.events.send((
        item.owner_session_id.clone(),
        Event::MergeUpdated { item: item.clone() },
    ));
}

/// Nothing merges after a restart: an item cut off by closing Henia is marked failed.
pub(crate) fn recover(store: &Store) -> Result<(), String> {
    let _guard = lock(&ITEMS_LOCK);
    let mut all = items(store)?;
    let mut changed = false;
    for item in all
        .iter_mut()
        .filter(|i| matches!(i.state, MergeState::Merging | MergeState::Verifying))
    {
        item.state = MergeState::Failed;
        item.error = Some("Henia was closed during the merge. Retry it.".into());
        changed = true;
    }
    if changed {
        store.set_json_setting(ITEMS, &all)?;
    }
    Ok(())
}

/// After a start: the repositories with branches still waiting get their worker.
pub(crate) fn resume(shared: &Arc<Shared>) {
    let mut repos: Vec<String> = items(&shared.store)
        .unwrap_or_default()
        .into_iter()
        .filter(|i| i.state == MergeState::Waiting)
        .map(|i| i.repo)
        .collect();
    repos.dedup();
    for repo in repos {
        kick(shared, &repo);
    }
}

// ---------------------------------------------------------------------------------------
// Commands

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    match command {
        Command::ListMergeQueue { session_id } => {
            let mut list = items(&shared.store)?;
            let auto = match &session_id {
                Some(id) => {
                    let family = usage::subtree(&shared.store.load_sessions()?, id);
                    list.retain(|i| {
                        family.contains(&i.owner_session_id)
                            || i.session_id.as_ref().is_some_and(|s| family.contains(s))
                    });
                    auto_enabled(&shared.store, id)
                }
                None => false,
            };
            list.sort_by_key(|i| i.queued_at);
            Ok(ResponseData::MergeQueue { items: list, auto })
        }
        Command::QueueMerge {
            workspace_id,
            target,
        } => Ok(ResponseData::MergeItem {
            item: enqueue(shared, &workspace_id, target, MergeQueuedBy::User).await?,
        }),
        Command::RetryMerge { item_id } => Ok(ResponseData::MergeItem {
            item: retry(shared, &item_id).await?,
        }),
        Command::RemoveMerge { item_id } => {
            let found = item(&shared.store, &item_id)?;
            if matches!(found.state, MergeState::Merging | MergeState::Verifying) {
                return Err("This branch is being merged. Remove it when it is done.".into());
            }
            update(&shared.store, &item_id, |_| None)?;
            let _ = shared
                .store
                .set_json_setting(&resolutions_key(&item_id), &Vec::<Resolved>::new());
            let _ = shared
                .events
                .send((found.owner_session_id, Event::WorkspacesChanged));
            Ok(ResponseData::Ok)
        }
        // The answer names the files in conflict; for the user, also where they are.
        Command::ResolveMerge { item_id, resolver } => match resolver {
            MergeResolver::Agent => {
                let item = resolve_with_agent(shared, &item_id).await?;
                Ok(ResponseData::MergeFiles {
                    root: String::new(),
                    files: item.conflicts,
                })
            }
            MergeResolver::User => {
                let (root, files) = resolve_by_user(shared, &item_id).await?;
                Ok(ResponseData::MergeFiles { root, files })
            }
        },
        Command::SetAutoMerge {
            session_id,
            enabled,
        } => {
            let _guard = lock(&ITEMS_LOCK);
            let mut all = auto_sessions(&shared.store);
            all.retain(|s| *s != session_id);
            if enabled {
                all.push(session_id);
            }
            shared.store.set_json_setting(AUTO, &all)?;
            Ok(ResponseData::Ok)
        }
        _ => Err("Not a command of the merge queue.".into()),
    }
}

fn no_hooks(shared: &Shared) -> PathBuf {
    shared.data_dir.join(workspace::FOLDER).join("no-hooks")
}

fn still_working(shared: &Arc<Shared>, copy: &Workspace) -> Result<(), String> {
    if let Some(id) = &copy.session_id {
        if let Ok(session) = shared.session(id) {
            if session.is_busy() || session.info().state == SessionState::Running {
                return Err(format!(
                    "\"{}\" is still working. Queue it when it has finished.",
                    copy.label
                ));
            }
        }
    }
    Ok(())
}

/// The branch checked out in a folder, `None` when it is detached.
fn current_branch(folder: &Path, no_hooks: &Path) -> Option<String> {
    Git::at(folder, no_hooks)
        .run(&["symbolic-ref", "--quiet", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

/// Queues a copy's branch, or puts its item back in line.
pub(crate) async fn enqueue(
    shared: &Arc<Shared>,
    workspace_id: &str,
    target: Option<String>,
    by: MergeQueuedBy,
) -> Result<MergeItem, String> {
    let copy = workspace::record(&shared.store, workspace_id)?;
    if copy.kind != WorkspaceKind::GitWorktree {
        return Err(format!(
            "\"{}\" is a plain copy of a folder that is not a git repository: it has no branch to merge. Apply it instead.",
            copy.label
        ));
    }
    let branch = copy.branch.clone().ok_or("This copy has no branch.")?;
    still_working(shared, &copy)?;
    let hooks = no_hooks(shared);
    let origin = copy.origin_path.clone();
    let (repo, target) = blocking(move || {
        workspace::check_git()?;
        let repo = workspace::repo_root(Path::new(&origin))?;
        let target = match target.filter(|t| !t.trim().is_empty()) {
            Some(target) => target.trim().to_string(),
            None => current_branch(Path::new(&origin), &hooks)
                .ok_or("The project folder is not on a branch. Name the branch to merge into.")?,
        };
        Git::at(&repo, &hooks)
            .run(&["rev-parse", "--verify", &format!("refs/heads/{target}")])
            .map_err(|_| format!("There is no branch \"{target}\" to merge into."))?;
        Ok((repo.display().to_string(), target))
    })
    .await?;
    let now = shared.clock.now_ms();
    let queued = {
        let _guard = lock(&ITEMS_LOCK);
        let mut all = items(&shared.store)?;
        let item = match all.iter_mut().find(|i| i.workspace_id == workspace_id) {
            Some(item) if matches!(item.state, MergeState::Merging | MergeState::Verifying) => {
                return Ok(item.clone());
            }
            Some(item) => {
                item.state = MergeState::Waiting;
                item.target = target;
                item.queued_by = by;
                item.queued_at = now;
                item.finished_at = None;
                item.conflicts.clear();
                item.regenerated.clear();
                item.resolver = None;
                item.verify = None;
                item.error = None;
                item.commit = None;
                item.log.clear();
                item.clone()
            }
            None => {
                let item = MergeItem {
                    id: new_id(),
                    workspace_id: workspace_id.to_string(),
                    session_id: copy.session_id.clone(),
                    owner_session_id: copy.owner_session_id.clone(),
                    label: copy.label.clone(),
                    branch,
                    repo,
                    target,
                    state: MergeState::Waiting,
                    queued_by: by,
                    queued_at: now,
                    finished_at: None,
                    conflicts: Vec::new(),
                    regenerated: Vec::new(),
                    resolver: None,
                    verify: None,
                    error: None,
                    commit: None,
                    log: Vec::new(),
                };
                all.push(item.clone());
                item
            }
        };
        shared.store.set_json_setting(ITEMS, &all)?;
        item
    };
    let _ = shared
        .store
        .set_json_setting(&resolutions_key(&queued.id), &Vec::<Resolved>::new());
    publish(shared, &queued);
    kick(shared, &queued.repo);
    Ok(queued)
}

async fn retry(shared: &Arc<Shared>, item_id: &str) -> Result<MergeItem, String> {
    let found = item(&shared.store, item_id)?;
    match found.state {
        MergeState::Merging | MergeState::Verifying => {
            return Err("This branch is being merged already.".into())
        }
        MergeState::Merged => return Err("This branch is merged already.".into()),
        _ => {}
    }
    if found.resolver == Some(MergeResolver::User) && found.state == MergeState::Conflict {
        let copy = workspace::record(&shared.store, &found.workspace_id)?;
        let scratch = shared.data_dir.join(workspace::FOLDER);
        let conflicts = found.conflicts.clone();
        blocking(move || finish_user_merge(&copy, &conflicts, &scratch)).await?;
    }
    let item = update(&shared.store, item_id, |mut i| {
        i.state = MergeState::Waiting;
        i.error = None;
        i.verify = None;
        i.finished_at = None;
        Some(i)
    })?
    .ok_or("There is no such item in the merge queue.")?;
    publish(shared, &item);
    kick(shared, &item.repo);
    Ok(item)
}

// ---------------------------------------------------------------------------------------
// Auto mode

/// A session's turn finished: when it works in a git copy whose owner merges by itself,
/// its branch is queued, unless it is in line already or holds nothing new.
pub(crate) fn turn_ended(shared: &Arc<Shared>, info: &SessionInfo, reason: TurnEnd) {
    let Some(workspace_id) = info.workspace_id.clone() else {
        return;
    };
    if reason != TurnEnd::Finished {
        return;
    }
    let Ok(copy) = workspace::record(&shared.store, &workspace_id) else {
        return;
    };
    if copy.kind != WorkspaceKind::GitWorktree
        || !auto_enabled(&shared.store, &copy.owner_session_id)
    {
        return;
    }
    let in_line = items(&shared.store).unwrap_or_default().iter().any(|i| {
        i.workspace_id == workspace_id
            && matches!(
                i.state,
                MergeState::Waiting | MergeState::Merging | MergeState::Verifying
            )
    });
    if in_line {
        return;
    }
    let shared = shared.clone();
    tokio::spawn(async move {
        let scratch = shared.data_dir.join(workspace::FOLDER);
        let for_status = copy.clone();
        let unapplied =
            blocking(move || Ok(workspace::status(for_status, false, &scratch).unapplied))
                .await
                .unwrap_or(false);
        if !unapplied {
            return;
        }
        // The session is still winding down its turn: queued once it is idle.
        for _ in 0..50 {
            if still_working(&shared, &copy).is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if let Err(error) = enqueue(&shared, &workspace_id, None, MergeQueuedBy::Auto).await {
            let _ = shared.events.send((
                copy.owner_session_id.clone(),
                Event::Error {
                    message: format!("The merge queue could not take \"{}\": {error}", copy.label),
                },
            ));
        }
    });
}

// ---------------------------------------------------------------------------------------
// The worker

fn kick(shared: &Arc<Shared>, repo: &str) {
    if !lock(&WORKING).insert(repo.to_string()) {
        return;
    }
    let shared = shared.clone();
    let repo = repo.to_string();
    tokio::spawn(async move {
        loop {
            let next = items(&shared.store).ok().and_then(|all| {
                all.into_iter()
                    .filter(|i| i.repo == repo && i.state == MergeState::Waiting)
                    .min_by_key(|i| i.queued_at)
            });
            match next {
                Some(next) => process(&shared, next).await,
                None => {
                    lock(&WORKING).remove(&repo);
                    // Queued between the look and the removal: go on.
                    let more = items(&shared.store)
                        .unwrap_or_default()
                        .iter()
                        .any(|i| i.repo == repo && i.state == MergeState::Waiting);
                    if !more || !lock(&WORKING).insert(repo.clone()) {
                        return;
                    }
                }
            }
        }
    });
}

fn set(shared: &Shared, id: &str, change: impl FnOnce(&mut MergeItem)) -> Option<MergeItem> {
    let item = update(&shared.store, id, |mut i| {
        change(&mut i);
        Some(i)
    })
    .ok()
    .flatten()?;
    publish(shared, &item);
    Some(item)
}

/// What one merge came to.
enum Outcome {
    Merged {
        commit: String,
        head: String,
        landed: String,
    },
    Failed(String),
    Conflict(Vec<String>),
    /// The target branch moved while the item was being merged.
    Moved,
}

/// Where the merge runs, and what it knows about the project.
struct Place {
    repo: PathBuf,
    /// The project folder inside the repository.
    prefix: PathBuf,
    scratch: PathBuf,
    no_hooks: PathBuf,
    config: Config,
}

async fn process(shared: &Arc<Shared>, start: MergeItem) {
    let id = start.id.clone();
    let mut moved = 0;
    loop {
        let outcome = merge_one(shared, &id).await;
        let now = shared.clock.now_ms();
        match outcome {
            Outcome::Moved if moved < MOVED_RETRIES => {
                moved += 1;
                set(shared, &id, |i| {
                    note(i, "The target branch moved meanwhile: merging again.")
                });
                continue;
            }
            Outcome::Moved => {
                set(shared, &id, |i| {
                    i.state = MergeState::Failed;
                    i.error = Some(
                        "The target branch kept moving while this branch was merged. Retry it."
                            .into(),
                    );
                    i.finished_at = Some(now);
                });
            }
            Outcome::Merged {
                commit,
                head,
                landed,
            } => {
                let workspace_id = start.workspace_id.clone();
                let _ = workspace::update(&shared.store, &workspace_id, |mut w| {
                    w.applied_at = Some(now);
                    w.applied_commit = Some(head.clone());
                    Some(w)
                });
                set(shared, &id, |i| {
                    i.state = MergeState::Merged;
                    note(
                        i,
                        format!("Merged as {} into {}. {landed}", short(&commit), i.target),
                    );
                    i.commit = Some(commit);
                    i.error = None;
                    i.finished_at = Some(now);
                });
                let _ = shared
                    .store
                    .set_json_setting(&resolutions_key(&id), &Vec::<Resolved>::new());
                let _ = shared
                    .events
                    .send((start.owner_session_id.clone(), Event::WorkspacesChanged));
            }
            Outcome::Failed(error) => {
                set(shared, &id, |i| {
                    note(i, format!("Stopped: {error}"));
                    i.state = MergeState::Failed;
                    i.error = Some(error);
                    i.finished_at = Some(now);
                });
            }
            Outcome::Conflict(files) => {
                set(shared, &id, |i| {
                    note(
                        i,
                        format!("Conflicts in source files: {}", files.join(", ")),
                    );
                    i.state = MergeState::Conflict;
                    i.conflicts = files;
                    i.error = None;
                });
            }
        }
        return;
    }
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(9)]
}

fn scratch_for(shared: &Shared, repo: &Path) -> PathBuf {
    let digest = Sha256::digest(repo.to_string_lossy().as_bytes());
    let name: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    shared.data_dir.join(FOLDER).join(name)
}

async fn merge_one(shared: &Arc<Shared>, id: &str) -> Outcome {
    let Ok(found) = item(&shared.store, id) else {
        return Outcome::Failed("The item is gone.".into());
    };
    let copy = match workspace::record(&shared.store, &found.workspace_id) {
        Ok(copy) => copy,
        Err(_) => return Outcome::Failed("Its copy was deleted.".into()),
    };
    if let Err(error) = still_working(shared, &copy) {
        return Outcome::Failed(error);
    }
    set(shared, id, |i| {
        i.state = MergeState::Merging;
        i.conflicts.clear();
        i.regenerated.clear();
        i.verify = None;
        note(i, format!("Merging {} into {}.", i.branch, i.target));
    });
    let hooks = no_hooks(shared);
    let copies = shared.data_dir.join(workspace::FOLDER);
    let repo = PathBuf::from(&found.repo);
    let scratch = scratch_for(shared, &repo);
    let target = found.target.clone();
    let for_copy = copy.clone();
    // The copy's own work, committed on its branch first.
    let prepared = blocking(move || {
        let copy_git = workspace::copy_git(&for_copy, &copies)?;
        if copy_git
            .run(&["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .is_ok()
        {
            return Err(
                "Its copy has a merge with conflict markers that is not finished. Resolve the markers there and retry."
                    .into(),
            );
        }
        let head = workspace::snapshot(&for_copy, &copies)?;
        let git = Git::at(&repo, &hooks);
        let tip = git.run(&["rev-parse", "--verify", &format!("refs/heads/{target}")])?;
        let prefix = workspace::prefix_in(&repo, Path::new(&for_copy.origin_path));
        let config = Config::read(&git, &tip, &prefix);
        Ok((head, tip, prefix, config))
    })
    .await;
    let (head, tip, prefix, config) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => return Outcome::Failed(error),
    };
    let place = Arc::new(Place {
        repo: PathBuf::from(&found.repo),
        prefix,
        scratch,
        no_hooks: no_hooks(shared),
        config,
    });
    let stored = resolutions(&shared.store, id);
    let tree = {
        let place = place.clone();
        let (tip, head) = (tip.clone(), head.clone());
        blocking(move || merge_tree(&place, &tip, &head)).await
    };
    let (tree, conflicted) = match tree {
        Ok(found) => found,
        Err(error) => return Outcome::Failed(error),
    };
    if conflicted.is_empty() {
        set(shared, id, |i| {
            note(i, "The branches merge without conflicts.")
        });
    }
    let rules = place.config.rules();
    let (generated, source): (Vec<String>, Vec<String>) = conflicted
        .iter()
        .cloned()
        .partition(|path| rule_for(&rules, path).is_some());
    let resolved: Vec<Resolved> = if source.is_empty() {
        Vec::new()
    } else {
        let covers = source
            .iter()
            .all(|path| stored.iter().any(|r| r.path == *path));
        if !covers {
            if !stored.is_empty() {
                let _ = shared
                    .store
                    .set_json_setting(&resolutions_key(id), &Vec::<Resolved>::new());
                set(shared, id, |i| {
                    note(
                        i,
                        "The conflicts changed since they were resolved: they need resolving again.",
                    )
                });
            }
            return Outcome::Conflict(source);
        }
        set(shared, id, |i| {
            note(
                i,
                format!("Using the agent's resolution of {}.", source.join(", ")),
            )
        });
        stored
            .into_iter()
            .filter(|r| source.contains(&r.path))
            .collect()
    };
    if !generated.is_empty() {
        set(shared, id, |i| {
            note(
                i,
                format!(
                    "Conflicts only in generated files: {}.",
                    generated.join(", ")
                ),
            )
        });
    }
    // The result in the merge worktree.
    let written = {
        let place = place.clone();
        let (tip, tree) = (tip.clone(), tree.clone());
        let resolved = resolved.clone();
        let generated = generated.clone();
        blocking(move || write_result(&place, &tip, &tree, &generated, &resolved)).await
    };
    if let Err(error) = written {
        return Outcome::Failed(error);
    }
    // Generated files made again by their command, once per command and folder.
    let mut runs: Vec<(String, PathBuf, Vec<String>)> = Vec::new();
    for path in &generated {
        let Some((command, folder)) = rule_for(&rules, path) else {
            continue;
        };
        match runs
            .iter_mut()
            .find(|(c, f, _)| *c == command && *f == folder)
        {
            Some(run) => run.2.push(path.clone()),
            None => runs.push((command, folder, vec![path.clone()])),
        }
    }
    let timeout = place.config.timeout();
    for (command, folder, paths) in &runs {
        let at = place.scratch.join(folder);
        let check = crate::attempts::run_check_for(command, &at, timeout).await;
        set(shared, id, |i| {
            note(i, format!("Ran `{command}`: {}", ran(&check)));
        });
        if !check.passed {
            return Outcome::Failed(format!(
                "`{command}` could not make {} again:\n{}",
                paths.join(", "),
                check.output
            ));
        }
    }
    // Everything the merge brought, the made-again files included, as one tree.
    let final_tree = {
        let place = place.clone();
        let generated = generated.clone();
        let resolved: Vec<String> = resolved.iter().map(|r| r.path.clone()).collect();
        blocking(move || stage(&place, &generated, &resolved)).await
    };
    let (final_tree, regenerated) = match final_tree {
        Ok(found) => found,
        Err(error) => return Outcome::Failed(error),
    };
    set(shared, id, |i| {
        i.regenerated = regenerated.clone();
        i.state = MergeState::Verifying;
    });
    let folder = place.scratch.join(&place.prefix);
    let verify = match place.config.verify.clone() {
        Some(command) => Some(command),
        None => {
            let origin = copy.origin_path.clone();
            crate::card::get(&shared.store, &origin)
                .filter(|c| c.confirmed)
                .and_then(|c| card_verify(&c.commands))
                .or_else(|| detect_verify(Path::new(&origin)))
        }
    };
    match &verify {
        Some(command) => {
            let check = crate::attempts::run_check_for(command, &folder, timeout).await;
            let passed = check.passed;
            set(shared, id, |i| {
                note(i, format!("Verify `{command}`: {}", ran(&check)));
                i.verify = Some(check.clone());
            });
            if !passed {
                return Outcome::Failed(format!("The verify command `{command}` failed."));
            }
        }
        None => {
            set(shared, id, |i| {
                note(
                    i,
                    "No verify command: add one to .henia/merge.json or the project card.",
                )
            });
        }
    }
    let message = format!(
        "Merge {} into {}: {}",
        found.branch, found.target, found.label
    );
    let landed = {
        let place = place.clone();
        let (tip, head, target) = (tip.clone(), head.clone(), found.target.clone());
        blocking(move || {
            let git = Git::at(&place.repo, &place.no_hooks);
            let commit = git.run(&[
                "commit-tree",
                &final_tree,
                "-p",
                &tip,
                "-p",
                &head,
                "-m",
                &message,
            ])?;
            Ok(land(&git, &place, &target, &tip, &commit).map(|note| (commit, note)))
        })
        .await
    };
    match landed {
        Ok(Ok((commit, landed))) => Outcome::Merged {
            commit,
            head,
            landed,
        },
        Ok(Err(Landing::Moved)) => Outcome::Moved,
        Ok(Err(Landing::Refused(error))) | Err(error) => Outcome::Failed(error),
    }
}

fn ran(check: &CheckResult) -> String {
    let seconds = check.duration_ms.div_ceil(1000);
    if check.passed {
        format!("passed in {seconds} s")
    } else {
        match check.exit_code {
            Some(code) => format!("failed with exit code {code} after {seconds} s"),
            None => format!("failed after {seconds} s"),
        }
    }
}

/// The merged tree of the target's tip and the branch's head, with the files that conflict.
/// Conflicting files hold conflict markers in that tree.
fn merge_tree(place: &Place, tip: &str, head: &str) -> Result<(String, Vec<String>), String> {
    workspace::check_git()?;
    let git = Git::at(&place.repo, &place.no_hooks);
    let (code, out, err) = git.output(
        &[
            "merge-tree",
            "--write-tree",
            "-z",
            "--name-only",
            "--no-messages",
            tip,
            head,
        ],
        None,
    )?;
    if code > 1 {
        return Err(format!("git merge-tree failed: {err}"));
    }
    let mut fields = workspace::split_z(&out).into_iter();
    let tree = fields.next().ok_or("git merge-tree gave no result")?;
    let mut conflicts: Vec<String> = fields.collect();
    conflicts.sort();
    conflicts.dedup();
    Ok((tree, conflicts))
}

/// Writes the merged tree into the merge worktree, made first when missing: generated
/// files as the target has them (their command makes them again), resolved files as the
/// agent wrote them.
fn write_result(
    place: &Place,
    tip: &str,
    tree: &str,
    generated: &[String],
    resolved: &[Resolved],
) -> Result<(), String> {
    let main = Git::at(&place.repo, &place.no_hooks);
    if !place.scratch.join(".git").exists() {
        workspace::remove_folder(&place.scratch)?;
        if let Some(parent) = place.scratch.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let _guard = lock(&workspace::GIT_LOCK);
        let _ = main.run(&["worktree", "prune"]);
        main.run(&[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            "--force",
            &place.scratch.display().to_string(),
            tip,
        ])?;
    }
    let git = Git::at(&place.scratch, &place.no_hooks);
    git.run(&["checkout", "--quiet", "--detach", "--force", tip])?;
    // Ignored files stay: built dependencies keep the next verify quick.
    git.run(&["clean", "-fdq"])?;
    git.run(&["read-tree", "--reset", "-u", tree])?;
    for path in generated {
        let in_target = main
            .run(&["cat-file", "-e", &format!("{tip}:{path}")])
            .is_ok();
        if in_target {
            git.run(&["checkout", tip, "--", path])?;
        } else {
            let _ = std::fs::remove_file(place.scratch.join(path));
        }
    }
    for file in resolved {
        if has_markers(&file.content) {
            return Err(format!(
                "The resolution of {} still has conflict markers.",
                file.path
            ));
        }
        let at = inside(&place.scratch, &file.path)?;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&at, &file.content)
            .map_err(|e| format!("Cannot write {}: {e}", file.path))?;
    }
    Ok(())
}

/// A path the agent named, kept inside the folder.
fn inside(root: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = Path::new(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
    {
        return Err(format!("{path} is not a path inside the repository."));
    }
    Ok(root.join(relative))
}

fn has_markers(text: &str) -> bool {
    text.lines()
        .any(|l| l.starts_with(MARKER) || l.starts_with(">>>>>>> ") || l == "=======")
        && text.lines().any(|l| l.starts_with(MARKER))
}

/// Stages the made-again and resolved files, and every changed file a generator's
/// patterns name, then writes the tree. Build output of the verify is never in it.
fn stage(
    place: &Place,
    generated: &[String],
    resolved: &[String],
) -> Result<(String, Vec<String>), String> {
    let git = Git::at(&place.scratch, &place.no_hooks);
    let rules = place.config.rules();
    let changed = workspace::split_z(&git.run_bytes(
        &["status", "--porcelain", "-z", "--untracked-files=all"],
        None,
    )?);
    let mut paths: Vec<String> = generated.iter().chain(resolved).cloned().collect();
    for entry in changed {
        // "XY path": the path starts at the fourth byte.
        let Some(path) = entry.get(3..) else { continue };
        if rule_for(&rules, path).is_some() && !paths.iter().any(|p| p == path) {
            paths.push(path.to_string());
        }
    }
    for path in generated {
        let text = std::fs::read_to_string(place.scratch.join(path)).unwrap_or_default();
        if has_markers(&text) {
            return Err(format!(
                "{path} still has conflict markers after its command ran."
            ));
        }
    }
    if !paths.is_empty() {
        let mut args = vec!["add", "-A", "--"];
        args.extend(paths.iter().map(String::as_str));
        git.run(&args)?;
    }
    let tree = git.run(&["write-tree"])?;
    let mut regenerated: Vec<String> = paths
        .into_iter()
        .filter(|p| !resolved.contains(p))
        .collect();
    regenerated.sort();
    Ok((tree, regenerated))
}

enum Landing {
    Moved,
    Refused(String),
}

/// Puts the merge commit on the target branch. Where the branch is checked out, that
/// folder is fast-forwarded by git, which refuses rather than overwrite changes there;
/// elsewhere the ref moves only if it is still where the merge started.
fn land(
    git: &Git,
    place: &Place,
    target: &str,
    tip: &str,
    commit: &str,
) -> Result<String, Landing> {
    let reference = format!("refs/heads/{target}");
    let list = git
        .run(&["worktree", "list", "--porcelain"])
        .map_err(Landing::Refused)?;
    let mut checked_out = None;
    let mut path = None;
    for line in list.lines() {
        if let Some(found) = line.strip_prefix("worktree ") {
            path = Some(PathBuf::from(found));
        } else if line.strip_prefix("branch ") == Some(reference.as_str()) {
            checked_out = path.clone();
        }
    }
    match checked_out {
        Some(folder) => {
            let there = Git::at(&folder, &place.no_hooks);
            let head = there
                .run(&["rev-parse", "--verify", "HEAD"])
                .map_err(Landing::Refused)?;
            if head != tip {
                return Err(Landing::Moved);
            }
            let (code, _, err) = there
                .output(&["merge", "--ff-only", "--quiet", commit], None)
                .map_err(Landing::Refused)?;
            if code != 0 {
                return Err(Landing::Refused(format!(
                    "{target} is checked out in {}, and git would not update it there: {err}",
                    folder.display()
                )));
            }
            Ok(format!("{} is up to date.", folder.display()))
        }
        None => {
            git.run(&["update-ref", &reference, commit, tip])
                .map_err(|_| Landing::Moved)?;
            Ok(format!(
                "{target} is not checked out anywhere; its ref moved."
            ))
        }
    }
}

// ---------------------------------------------------------------------------------------
// The project's rules

/// `.henia/merge.json`, from the target branch.
#[derive(Debug, Default, Deserialize)]
struct Config {
    #[serde(default)]
    verify: Option<String>,
    #[serde(default)]
    verify_timeout_minutes: Option<u64>,
    #[serde(default)]
    generated: Vec<Generated>,
}

#[derive(Debug, Clone, Deserialize)]
struct Generated {
    /// Globs relative to the repository's top folder.
    paths: Vec<String>,
    /// Run in the repository's top folder.
    command: String,
}

/// Lockfiles and the command that writes each again, run in the lockfile's folder.
const LOCKFILES: &[(&str, &str)] = &[
    (
        "package-lock.json",
        "npm install --package-lock-only --ignore-scripts --no-audit --no-fund",
    ),
    (
        "npm-shrinkwrap.json",
        "npm install --package-lock-only --ignore-scripts --no-audit --no-fund",
    ),
    (
        "pnpm-lock.yaml",
        "pnpm install --lockfile-only --ignore-scripts",
    ),
    ("yarn.lock", "yarn install --ignore-scripts"),
    ("Cargo.lock", "cargo update --workspace"),
    ("go.sum", "go mod tidy"),
    ("poetry.lock", "poetry lock --no-update"),
    ("composer.lock", "composer update --lock --no-scripts"),
];

struct Rule {
    matchers: Vec<GlobMatcher>,
    command: String,
    /// Declared rules run at the top folder, lockfiles in their own folder.
    at_top: bool,
}

impl Config {
    fn read(git: &Git, tip: &str, prefix: &Path) -> Self {
        let mut places = Vec::new();
        if !prefix.as_os_str().is_empty() {
            places.push(format!(
                "{}/.henia/merge.json",
                prefix.to_string_lossy().replace('\\', "/")
            ));
        }
        places.push(".henia/merge.json".into());
        for place in places {
            if let Ok(text) = git.run(&["show", &format!("{tip}:{place}")]) {
                if let Ok(config) = serde_json::from_str::<Config>(&text) {
                    return config;
                }
            }
        }
        Self::default()
    }

    fn timeout(&self) -> Duration {
        Duration::from_secs(
            60 * self
                .verify_timeout_minutes
                .unwrap_or(DEFAULT_TIMEOUT_MINUTES)
                .clamp(1, 24 * 60),
        )
    }

    fn rules(&self) -> Vec<Rule> {
        let mut rules: Vec<Rule> = self
            .generated
            .iter()
            .map(|g| Rule {
                matchers: g
                    .paths
                    .iter()
                    .filter_map(|p| Glob::new(p).ok().map(|g| g.compile_matcher()))
                    .collect(),
                command: g.command.clone(),
                at_top: true,
            })
            .collect();
        rules.extend(LOCKFILES.iter().map(|(name, command)| {
            Rule {
                matchers: [*name, &format!("**/{name}")]
                    .iter()
                    .filter_map(|p| Glob::new(p).ok().map(|g| g.compile_matcher()))
                    .collect(),
                command: command.to_string(),
                at_top: false,
            }
        }));
        rules
    }
}

/// The command that makes a generated file again, and the folder it runs in.
fn rule_for(rules: &[Rule], path: &str) -> Option<(String, PathBuf)> {
    let rule = rules
        .iter()
        .find(|r| r.matchers.iter().any(|m| m.is_match(path)))?;
    let folder = if rule.at_top {
        PathBuf::new()
    } else {
        Path::new(path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default()
    };
    Some((rule.command.clone(), folder))
}

/// A test command from the project card's commands, the first that runs tests.
fn card_verify(commands: &[String]) -> Option<String> {
    commands.iter().find_map(|line| {
        let command = match line.split('`').nth(1) {
            Some(quoted) if line.contains('`') => quoted.trim(),
            _ => line.split(" - ").next().unwrap_or(line).trim(),
        };
        let lower = command.to_ascii_lowercase();
        (lower.contains("test") && !command.is_empty()).then(|| command.to_string())
    })
}

/// The usual test command of the project's kind.
fn detect_verify(folder: &Path) -> Option<String> {
    if folder.join("Cargo.toml").is_file() {
        return Some("cargo test".into());
    }
    if let Ok(text) = std::fs::read_to_string(folder.join("package.json")) {
        let test = serde_json::from_str::<serde_json::Value>(text.trim_start_matches('\u{feff}'))
            .ok()
            .and_then(|v| v["scripts"]["test"].as_str().map(str::to_string));
        if test.is_some_and(|t| !t.contains("no test specified")) {
            return Some("npm test".into());
        }
    }
    if folder.join("go.mod").is_file() {
        return Some("go test ./...".into());
    }
    let pytest = folder.join("pytest.ini").is_file()
        || std::fs::read_to_string(folder.join("pyproject.toml"))
            .is_ok_and(|t| t.contains("[tool.pytest"));
    if pytest {
        return Some("python -m pytest".into());
    }
    if std::fs::read_to_string(folder.join("Makefile"))
        .is_ok_and(|t| t.lines().any(|l| l.starts_with("test:")))
    {
        return Some("make test".into());
    }
    None
}

// ---------------------------------------------------------------------------------------
// Resolving conflicts in source files

/// Writes the merge of the target into the copy, conflict markers included, for the user
/// to resolve there.
async fn resolve_by_user(
    shared: &Arc<Shared>,
    item_id: &str,
) -> Result<(String, Vec<String>), String> {
    let found = item(&shared.store, item_id)?;
    if found.state != MergeState::Conflict {
        return Err("This branch has no conflicts waiting.".into());
    }
    let copy = workspace::record(&shared.store, &found.workspace_id)?;
    still_working(shared, &copy)?;
    let copies = shared.data_dir.join(workspace::FOLDER);
    let hooks = no_hooks(shared);
    let target = found.target.clone();
    let repo = PathBuf::from(&found.repo);
    let for_copy = copy.clone();
    let files = blocking(move || {
        let git = workspace::copy_git(&for_copy, &copies)?;
        let pending = git
            .run(&["rev-parse", "-q", "--verify", "MERGE_HEAD"])
            .is_ok();
        if !pending {
            workspace::snapshot(&for_copy, &copies)?;
            let tip = Git::at(&repo, &hooks).run(&[
                "rev-parse",
                "--verify",
                &format!("refs/heads/{target}"),
            ])?;
            let (code, _, err) = git.output(&["merge", "--no-ff", "--no-commit", &tip], None)?;
            if code > 1 {
                return Err(format!("git merge failed in the copy: {err}"));
            }
        }
        Ok(workspace::split_z(&git.run_bytes(
            &["diff", "--name-only", "-z", "--diff-filter=U"],
            None,
        )?))
    })
    .await?;
    let root = workspace::tree_of(&copy).display().to_string();
    let mut files = files;
    if files.is_empty() {
        // Nothing left in conflict: the files keep their markers until edited, so name the
        // ones the queue found.
        files = found.conflicts.clone();
    }
    set(shared, item_id, |i| {
        i.resolver = Some(MergeResolver::User);
        note(
            i,
            "The merge of the target is written in the copy with conflict markers, for the user.",
        );
    });
    Ok((root, files))
}

/// The user resolved the markers in the copy: the merge there is committed.
fn finish_user_merge(copy: &Workspace, conflicts: &[String], copies: &Path) -> Result<(), String> {
    let git = workspace::copy_git(copy, copies)?;
    if git
        .run(&["rev-parse", "-q", "--verify", "MERGE_HEAD"])
        .is_err()
    {
        return Ok(());
    }
    let tree = workspace::tree_of(copy);
    // The merge in the copy may conflict in more files than the queue first found (the
    // target moved, generated files): every file git left unmerged is checked too.
    let mut checked = workspace::split_z(
        &git.run_bytes(&["diff", "--name-only", "-z", "--diff-filter=U"], None)?,
    );
    for path in conflicts {
        if !checked.contains(path) {
            checked.push(path.clone());
        }
    }
    let left: Vec<&String> = checked
        .iter()
        .filter(|path| {
            std::fs::read_to_string(tree.join(path)).is_ok_and(|text| has_markers(&text))
        })
        .collect();
    if !left.is_empty() {
        return Err(format!(
            "These files still have conflict markers: {}",
            left.iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    git.run(&["add", "-A"])?;
    git.run(&["commit", "--quiet", "--no-edit", "--no-verify"])?;
    Ok(())
}

/// The conflicting regions of a file with conflict markers, with a few lines around them.
fn hunks(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut keep = vec![false; lines.len()];
    let mut inside = false;
    for (at, line) in lines.iter().enumerate() {
        if line.starts_with(MARKER) {
            inside = true;
        }
        if inside {
            let end = (at + 4).min(lines.len());
            for slot in &mut keep[at.saturating_sub(3)..end] {
                *slot = true;
            }
        }
        if line.starts_with(">>>>>>> ") {
            inside = false;
        }
    }
    let mut out = String::new();
    let mut gap = false;
    for (at, line) in lines.iter().enumerate() {
        if keep[at] {
            if gap && !out.is_empty() {
                out.push_str("...\n");
            }
            gap = false;
            out.push_str(&format!("{:>5} | {line}\n", at + 1));
        } else {
            gap = true;
        }
        if out.len() > HUNK_CHARS {
            out.push_str("... (cut)\n");
            break;
        }
    }
    out
}

/// Asks the session the copy belongs to to resolve the conflicts with its tool.
async fn resolve_with_agent(shared: &Arc<Shared>, item_id: &str) -> Result<MergeItem, String> {
    let found = item(&shared.store, item_id)?;
    if found.state != MergeState::Conflict {
        return Err("This branch has no conflicts waiting.".into());
    }
    let owner = shared.session(&found.owner_session_id)?;
    if owner.info().engine.kind == EngineKind::Agent {
        return Err(
            "The session this copy belongs to runs on an external agent, which has no merge queue tool. Resolve the conflicts yourself."
                .into(),
        );
    }
    let copy = workspace::record(&shared.store, &found.workspace_id)?;
    let child = copy
        .session_id
        .as_ref()
        .and_then(|id| shared.session(id).ok());
    let (task, report) = match &child {
        Some(child) => {
            let snapshot = child.snapshot();
            let first = |role: henia_protocol::Role, last: bool| {
                let mut found = snapshot
                    .messages
                    .iter()
                    .filter(|m| m.role == role && !m.text.trim().is_empty());
                let message = if last {
                    found.next_back()
                } else {
                    found.next()
                };
                message.map(|m| clip(&m.text, 1_500)).unwrap_or_default()
            };
            (
                first(henia_protocol::Role::User, false),
                first(henia_protocol::Role::Assistant, true),
            )
        }
        None => (String::new(), String::new()),
    };
    let hooks = no_hooks(shared);
    let copies = shared.data_dir.join(workspace::FOLDER);
    let repo = PathBuf::from(&found.repo);
    let (target, branch, conflicts) = (
        found.target.clone(),
        found.branch.clone(),
        found.conflicts.clone(),
    );
    let for_copy = copy.clone();
    let context = blocking(move || {
        let git = Git::at(&repo, &hooks);
        let head = workspace::snapshot(&for_copy, &copies)?;
        let tip = git.run(&["rev-parse", "--verify", &format!("refs/heads/{target}")])?;
        let base = git.run(&["merge-base", &tip, &head]).unwrap_or_default();
        let log = |range: String| {
            git.run(&["log", "--format=- %s", "-n", "20", &range])
                .unwrap_or_default()
        };
        let theirs = log(format!("{base}..{head}"));
        let ours = log(format!("{base}..{tip}"));
        let (code, out, _) = git.output(
            &[
                "merge-tree",
                "--write-tree",
                "-z",
                "--name-only",
                "--no-messages",
                &tip,
                &head,
            ],
            None,
        )?;
        let tree = if code <= 1 {
            workspace::split_z(&out)
                .into_iter()
                .next()
                .unwrap_or_default()
        } else {
            String::new()
        };
        let mut files = String::new();
        for path in &conflicts {
            let text = git
                .run(&["show", &format!("{tree}:{path}")])
                .unwrap_or_default();
            files.push_str(&format!("\n### {path}\n```\n{}```\n", hunks(&text)));
        }
        Ok((theirs, ours, files, branch))
    })
    .await?;
    let (theirs, ours, files, branch) = context;
    let mut prompt = format!(
        "The merge queue could not merge the branch `{branch}` of the copy \"{label}\" into \
         `{target}`: these source files conflict, and Henia does not guess. Resolve them.\n\n\
         Intent of `{branch}` (the copy):\n- Task: {task}\n- Its final report: {report}\n\
         Commits:\n{theirs}\n\nIntent of `{target}` since they parted, its commits:\n{ours}\n\n\
         The conflicting regions, with line numbers (`<<<<<<<` is `{target}`, `>>>>>>>` is the \
         copy):\n{files}\n\
         Keep what both sides meant. Then call the `{NAME}` tool with action `resolve`, item_id \
         `{id}`, and `files`: each conflicting path with its whole resolved content, without \
         conflict markers. Read the files first if you need more than the regions above: they \
         are in the copy at {copy_path}. The queue then merges again and runs the verify command.",
        label = found.label,
        target = found.target,
        task = if task.is_empty() {
            "(unknown)".into()
        } else {
            task
        },
        report = if report.is_empty() {
            "(none)".into()
        } else {
            report
        },
        theirs = if theirs.is_empty() {
            "(none)".into()
        } else {
            theirs
        },
        ours = if ours.is_empty() {
            "(none)".into()
        } else {
            ours
        },
        id = found.id,
        copy_path = workspace::tree_of(&copy).display(),
    );
    if prompt.len() > PROMPT_CHARS {
        prompt = clip(&prompt, PROMPT_CHARS);
    }
    owner.send_message(prompt, Delivery::Queue)?;
    let item = set(shared, item_id, |i| {
        i.resolver = Some(MergeResolver::Agent);
        note(i, "The agent was asked to resolve the conflicts.");
    })
    .ok_or("There is no such item in the merge queue.")?;
    Ok(item)
}

fn clip(text: &str, chars: usize) -> String {
    if text.chars().count() <= chars {
        return text.trim().to_string();
    }
    let cut: String = text.chars().take(chars).collect();
    format!("{}...", cut.trim_end())
}

// ---------------------------------------------------------------------------------------
// The agent's tool

pub(crate) fn tool_def() -> ToolDef {
    ToolDef {
        name: NAME.into(),
        description: "The merge queue merges the branches of isolated copies (made by `delegate` \
            with isolation, or isolated subsessions) into their target branch one at a time, \
            makes conflicting generated files again and runs the project's verify command. \
            `list` shows the items of this session and its children; `add` queues a copy by \
            `workspace_id` (optional `target` branch); `retry` puts a failed item back in line; \
            `resolve` gives the whole resolved content of each conflicting file of an item in \
            conflict (`item_id`, `files`). Nothing is pushed."
            .into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["list", "add", "retry", "resolve"] },
                "workspace_id": { "type": "string" },
                "target": { "type": "string", "description": "The branch to merge into" },
                "item_id": { "type": "string" },
                "files": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": { "type": "string" },
                            "content": { "type": "string" }
                        },
                        "required": ["path", "content"]
                    }
                }
            },
            "required": ["action"]
        }),
    }
}

fn describe(item: &MergeItem) -> String {
    let state = match item.state {
        MergeState::Waiting => "waiting",
        MergeState::Merging => "merging",
        MergeState::Verifying => "verifying",
        MergeState::Merged => "merged",
        MergeState::Failed => "failed",
        MergeState::Conflict => "conflict",
    };
    let mut line = format!(
        "- {} `{}` -> `{}`: {state} (item_id {}, workspace_id {})",
        item.label, item.branch, item.target, item.id, item.workspace_id
    );
    if !item.conflicts.is_empty() {
        line.push_str(&format!("; conflicts: {}", item.conflicts.join(", ")));
    }
    if let Some(error) = &item.error {
        line.push_str(&format!("; {error}"));
    }
    line
}

/// What a call of the tool would do, in words for the user's question. `None` for a call
/// that only reads the queue, `Err` for one the agent may not make at all.
pub(crate) fn call_text(shared: &Shared, arguments: &str) -> Result<Option<String>, String> {
    let Ok(args) = serde_json::from_str::<serde_json::Value>(arguments) else {
        return Ok(None);
    };
    let action = args["action"].as_str().unwrap_or_default();
    let label = |item_id: &str| {
        item(&shared.store, item_id)
            .map(|i| format!("{} ({} into {})", i.label, i.branch, i.target))
            .unwrap_or_else(|_| item_id.to_string())
    };
    let item_id = args["item_id"].as_str().unwrap_or_default();
    Ok(Some(match action {
        "list" => return Ok(None),
        "add" => {
            let id = args["workspace_id"].as_str().unwrap_or_default();
            let found = workspace::record(&shared.store, id).ok();
            if let (Some(found), Some(target)) = (&found, args["target"].as_str()) {
                agent_target(shared, found, target)?;
            }
            let copy = found.map(|w| w.label).unwrap_or_else(|| id.to_string());
            let target = args["target"]
                .as_str()
                .map(|t| format!(" into {t}"))
                .unwrap_or_default();
            format!("merge queue: merge \"{copy}\"{target}, run the project's verify command and commit")
        }
        "retry" => format!(
            "merge queue: merge {} again and run the verify command",
            label(item_id)
        ),
        "resolve" => {
            let files: Vec<&str> = args["files"]
                .as_array()
                .map(|f| f.iter().filter_map(|f| f["path"].as_str()).collect())
                .unwrap_or_default();
            format!(
                "merge queue: resolve {} with the agent's version of {}, then merge and verify",
                label(item_id),
                files.join(", ")
            )
        }
        other => format!("merge queue: {other}"),
    }))
}

/// The agent merges into the branch of the project folder only; another target is the
/// user's choice.
fn agent_target(shared: &Shared, copy: &Workspace, target: &str) -> Result<(), String> {
    if target.trim().is_empty() {
        return Ok(());
    }
    let current = current_branch(Path::new(&copy.origin_path), &no_hooks(shared));
    if current.as_deref() == Some(target.trim()) {
        return Ok(());
    }
    Err(format!(
        "The agent can queue a copy only into the branch of the project folder ({}). The user picks another target in the copies list.",
        current.unwrap_or_else(|| "none".into())
    ))
}

/// Runs the tool for a session. `Err` is a failed call.
pub(crate) async fn run_tool(
    shared: &Arc<Shared>,
    session_id: &str,
    arguments: &str,
) -> Result<String, String> {
    #[derive(Deserialize)]
    struct Args {
        action: String,
        workspace_id: Option<String>,
        target: Option<String>,
        item_id: Option<String>,
        #[serde(default)]
        files: Vec<Resolved>,
    }
    let args: Args =
        serde_json::from_str(arguments).map_err(|e| format!("Invalid arguments: {e}"))?;
    let family = usage::subtree(&shared.store.load_sessions()?, session_id);
    let mine = |item: &MergeItem| {
        family.contains(&item.owner_session_id)
            || item.session_id.as_ref().is_some_and(|s| family.contains(s))
    };
    let own_item = |id: Option<String>| -> Result<MergeItem, String> {
        let id = id.ok_or("Give the `item_id`.")?;
        let found = item(&shared.store, &id)?;
        if !mine(&found) {
            return Err("That item does not belong to this session.".into());
        }
        Ok(found)
    };
    match args.action.as_str() {
        "list" => {
            let list: Vec<String> = items(&shared.store)?
                .iter()
                .filter(|i| mine(i))
                .map(describe)
                .collect();
            let copies: Vec<String> = workspace::records(&shared.store)?
                .into_iter()
                .filter(|w| {
                    w.kind == WorkspaceKind::GitWorktree && family.contains(&w.owner_session_id)
                })
                .map(|w| format!("- {} (workspace_id {})", w.label, w.id))
                .collect();
            Ok(format!(
                "Queue:\n{}\n\nCopies of this session that can be queued:\n{}",
                if list.is_empty() {
                    "(empty)".into()
                } else {
                    list.join("\n")
                },
                if copies.is_empty() {
                    "(none)".into()
                } else {
                    copies.join("\n")
                }
            ))
        }
        "add" => {
            let id = args.workspace_id.ok_or("Give the `workspace_id`.")?;
            let copy = workspace::record(&shared.store, &id)?;
            if !family.contains(&copy.owner_session_id) {
                return Err("That copy does not belong to this session.".into());
            }
            if let Some(target) = &args.target {
                agent_target(shared, &copy, target)?;
            }
            let queued = enqueue(shared, &id, args.target, MergeQueuedBy::Agent).await?;
            Ok(format!("Queued.\n{}", describe(&queued)))
        }
        "retry" => {
            let found = own_item(args.item_id)?;
            let queued = retry(shared, &found.id).await?;
            Ok(format!("Back in line.\n{}", describe(&queued)))
        }
        "resolve" => {
            let found = own_item(args.item_id)?;
            if found.state != MergeState::Conflict {
                return Err("That item has no conflicts waiting.".into());
            }
            let missing: Vec<&String> = found
                .conflicts
                .iter()
                .filter(|path| !args.files.iter().any(|f| f.path == **path))
                .collect();
            if !missing.is_empty() {
                return Err(format!(
                    "Give the resolved content of every conflicting file. Missing: {}",
                    missing
                        .iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            if let Some(file) = args.files.iter().find(|f| has_markers(&f.content)) {
                return Err(format!("{} still has conflict markers.", file.path));
            }
            let files: Vec<Resolved> = args
                .files
                .into_iter()
                .filter(|f| found.conflicts.contains(&f.path))
                .collect();
            shared
                .store
                .set_json_setting(&resolutions_key(&found.id), &files)?;
            let queued = update(&shared.store, &found.id, |mut i| {
                i.state = MergeState::Waiting;
                i.resolver = Some(MergeResolver::Agent);
                note(&mut i, "The agent resolved the conflicts.");
                Some(i)
            })?
            .ok_or("There is no such item in the merge queue.")?;
            publish(shared, &queued);
            kick(shared, &queued.repo);
            Ok(format!(
                "Resolution taken: the queue merges again and runs the verify command.\n{}",
                describe(&queued)
            ))
        }
        other => Err(format!("Unknown action `{other}`.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_json_with_a_byte_order_mark_gives_the_test_command() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("package.json"),
            "\u{feff}{\"scripts\":{\"test\":\"jest\"}}",
        )
        .unwrap();
        assert_eq!(detect_verify(dir.path()).as_deref(), Some("npm test"));
    }

    #[test]
    fn generated_files_follow_the_project_rules_and_lockfiles() {
        let config: Config = serde_json::from_str(
            r#"{"verify":"cargo test","generated":[{"paths":["bindings/**/*.ts"],"command":"gen"}]}"#,
        )
        .unwrap();
        let rules = config.rules();
        assert_eq!(
            rule_for(&rules, "bindings/a/B.ts"),
            Some(("gen".into(), PathBuf::new()))
        );
        let (command, folder) = rule_for(&rules, "apps/ui/package-lock.json").unwrap();
        assert!(command.starts_with("npm install"));
        assert_eq!(folder, PathBuf::from("apps/ui"));
        assert!(rule_for(&rules, "src/main.rs").is_none());
        assert_eq!(config.timeout(), Duration::from_secs(30 * 60));
    }

    #[test]
    fn markers_and_hunks_are_found() {
        let text = "a\nb\n<<<<<<< ours\nx\n=======\ny\n>>>>>>> theirs\nc\nd\ne\nf\ng\nh\n";
        assert!(has_markers(text));
        assert!(!has_markers("a\n=======\nb\n"));
        let found = hunks(text);
        assert!(found.contains("<<<<<<< ours") && found.contains("    8 | c"));
        assert!(!found.contains("| h"));
    }

    #[test]
    fn the_card_names_a_test_command() {
        let commands = vec![
            "`npm run dev` - starts the app".to_string(),
            "`cargo test --workspace` - runs the tests".to_string(),
        ];
        assert_eq!(
            card_verify(&commands).as_deref(),
            Some("cargo test --workspace")
        );
        assert_eq!(card_verify(&["npm run build".into()]), None);
    }

    #[test]
    fn paths_from_the_agent_stay_inside() {
        let root = Path::new("/repo");
        assert!(inside(root, "src/a.rs").is_ok());
        assert!(inside(root, "../x").is_err());
        assert!(inside(root, "/etc/passwd").is_err());
    }
}
