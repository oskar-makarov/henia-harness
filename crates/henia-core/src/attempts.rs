//! Commands for isolated copies, and several attempts at one task: each attempt is a
//! subsession in its own copy, checked by a command the user gives when it ends, and the
//! user applies the best one.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use henia_protocol::{
    ApplyOutcome, Attempt, AttemptGroup, AttemptState, CheckResult, Command, Event, ResponseData,
    RunTarget, SessionKind, Workspace, WorkspaceStatus,
};
use tokio::io::AsyncReadExt;
use tokio_util::sync::CancellationToken;

use crate::app::{NewSession, Shared};
use crate::delegate::{self, target_text};
use crate::store::Store;
use crate::workspace::{self, NewWorkspace};
use crate::{lock, new_id, now_ms, usage};

const GROUPS: &str = "attempt_groups";
const CHECK_TIMEOUT: Duration = Duration::from_secs(15 * 60);
/// How long a request for the list of copies waits for the scan in front of it. Scans run
/// one at a time; a second request queues behind the first instead of failing.
const SCAN_WAIT: Duration = Duration::from_secs(120);
const CHECK_OUTPUT_CHARS: usize = 6_000;
static GROUPS_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn scratch(shared: &Shared) -> PathBuf {
    shared.data_dir.join(workspace::FOLDER)
}

/// Runs blocking copy work off the async threads.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let scratch = scratch(shared);
    match command {
        Command::ListWorkspaces { session_id } => {
            static SCANS: std::sync::OnceLock<Arc<tokio::sync::Semaphore>> =
                std::sync::OnceLock::new();
            let permit = match tokio::time::timeout(
                SCAN_WAIT,
                SCANS
                    .get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
                    .clone()
                    .acquire_owned(),
            )
            .await
            {
                Ok(Ok(permit)) => permit,
                _ => return Err("Workspace scan is busy. Try again later.".into()),
            };
            let diagnostics = shared.diagnostics.capture();
            let store = shared.clone();
            let family = match &session_id {
                Some(id) => {
                    let mut step = diagnostics.step("workspace", "sessions", Some(id));
                    let sessions = store.store.load_sessions();
                    step.result(&sessions);
                    Some(usage::subtree(&sessions?, id))
                }
                None => None,
            };
            let mut queued = diagnostics.step("workspace", "queue", None);
            let workspaces = blocking(move || {
                let _permit = permit;
                queued.finish("ok");
                let mut listing = diagnostics.step("workspace", "list", None);
                let result = (|| {
                    let mut step = diagnostics.step("workspace", "records", None);
                    let records = workspace::records(&store.store);
                    step.result(&records);
                    Ok(records?
                        .into_iter()
                        .filter(|w| {
                            family.as_ref().is_none_or(|f| {
                                f.contains(&w.owner_session_id)
                                    || w.session_id.as_ref().is_some_and(|s| f.contains(s))
                            })
                        })
                        .map(|w| workspace::status_logged(w, false, &scratch, Some(&diagnostics)))
                        .collect::<Vec<_>>())
                })();
                listing.result(&result);
                result
            })
            .await?;
            Ok(ResponseData::Workspaces { workspaces })
        }
        Command::GetWorkspaceDiff { workspace_id } => {
            let found = workspace::record(&shared.store, &workspace_id)?;
            // Reading the diff commits in the copy: not while its session uses git there.
            still_working(shared, &found)?;
            let diff = blocking(move || workspace::diff(&found, &scratch)).await?;
            Ok(ResponseData::WorkspaceDiff { diff })
        }
        Command::ApplyWorkspace {
            workspace_id,
            with_conflicts,
        } => {
            let found = workspace::record(&shared.store, &workspace_id)?;
            let outcome = apply(shared, found, with_conflicts).await?;
            Ok(ResponseData::Applied { outcome })
        }
        Command::DeleteWorkspace {
            workspace_id,
            force,
        } => {
            let store = shared.clone();
            let data_dir = shared.data_dir.clone();
            match workspace::record(&store.store, &workspace_id) {
                Ok(found) => {
                    let owner = found.owner_session_id.clone();
                    if let Some(id) = &found.session_id {
                        if let Ok(session) = shared.session(id) {
                            session.stop();
                        }
                    }
                    blocking(move || workspace::delete(&store.store, &found, force, &scratch))
                        .await?;
                    changed(shared, &owner);
                }
                // A leftover folder no record knows.
                Err(_) if force => {
                    blocking(move || {
                        workspace::delete_unknown(&store.store, &data_dir, &workspace_id)
                    })
                    .await?
                }
                Err(error) => return Err(error),
            }
            Ok(ResponseData::Ok)
        }
        Command::ListOrphanWorkspaces => {
            let store = shared.clone();
            let data_dir = shared.data_dir.clone();
            let finished = finished_copies(&shared.store)?;
            let workspaces =
                blocking(move || workspace::orphans(&store.store, &data_dir, &finished)).await?;
            Ok(ResponseData::Workspaces { workspaces })
        }
        Command::CleanOrphanWorkspaces => {
            let finished = finished_copies(&shared.store)?;
            let store = shared.clone();
            let data_dir = shared.data_dir.clone();
            let (deleted, kept) =
                blocking(move || workspace::clean_orphans(&store.store, &data_dir, &finished))
                    .await?;
            Ok(ResponseData::Cleaned { deleted, kept })
        }
        Command::GetWorkspaceSizes => {
            let store = shared.clone();
            let data_dir = shared.data_dir.clone();
            let sizes = blocking(move || {
                let mut all: Vec<Workspace> = workspace::records(&store.store)?;
                // Folders no record knows take room too.
                for found in workspace::orphans(&store.store, &data_dir, &[])? {
                    if !all.iter().any(|w| w.id == found.workspace.id) {
                        all.push(found.workspace);
                    }
                }
                Ok(all
                    .iter()
                    .map(|w| {
                        let sizes = workspace::sizes(w, &scratch);
                        henia_protocol::WorkspaceSize {
                            workspace_id: w.id.clone(),
                            bytes: sizes.total,
                            build_bytes: sizes.build,
                            history_bytes: sizes.history,
                        }
                    })
                    .collect::<Vec<_>>())
            })
            .await?;
            Ok(ResponseData::WorkspaceSizes { sizes })
        }
        Command::CleanWorkspaceBuild { workspace_id } => {
            let all = workspace::records(&shared.store)?;
            let chosen: Vec<Workspace> = match &workspace_id {
                Some(id) => vec![workspace::record(&shared.store, id)?],
                None => all,
            };
            let mut idle = Vec::new();
            let mut busy = Vec::new();
            for found in chosen {
                match still_working(shared, &found) {
                    Ok(()) => idle.push(found),
                    // One copy asked for by name says why it was not cleaned.
                    Err(error) if workspace_id.is_some() => return Err(error),
                    Err(_) => busy.push(found.id),
                }
            }
            let freed_bytes = blocking(move || {
                let mut freed = 0;
                for found in &idle {
                    freed += workspace::clean_build(found, &scratch)?;
                }
                Ok(freed)
            })
            .await?;
            Ok(ResponseData::BuildCleaned { freed_bytes, busy })
        }
        Command::StartAttempts {
            session_id,
            task,
            count,
            check_command,
            targets,
            carry_changes,
            delete_others,
        } => {
            let group = start(
                shared,
                Start {
                    session_id,
                    task,
                    count,
                    check_command,
                    targets,
                    carry_changes,
                    delete_others,
                },
            )
            .await?;
            Ok(ResponseData::AttemptGroup { group })
        }
        Command::ListAttempts { session_id } => Ok(ResponseData::AttemptGroups {
            groups: groups(&shared.store)?
                .into_iter()
                .filter(|g| g.session_id == session_id)
                .collect(),
        }),
        Command::ApplyAttempt {
            group_id,
            workspace_id,
            with_conflicts,
        } => {
            let group = group(&shared.store, &group_id)?;
            if !group
                .attempts
                .iter()
                .any(|a| a.workspace_id == workspace_id)
            {
                return Err("This copy is not one of the group's attempts.".into());
            }
            let found = workspace::record(&shared.store, &workspace_id)?;
            let outcome = apply(shared, found, with_conflicts).await?;
            if let ApplyOutcome::Applied { .. } = outcome {
                let group = update_group(&shared.store, &group_id, |g| {
                    g.applied = Some(workspace_id.clone())
                })?;
                if group.delete_others {
                    let others: Vec<String> = group
                        .attempts
                        .iter()
                        .map(|a| a.workspace_id.clone())
                        .filter(|w| *w != workspace_id)
                        .collect();
                    discard(shared, &group, &others).await;
                }
                announce(shared, &group_id);
            }
            Ok(ResponseData::Applied { outcome })
        }
        Command::ReviseAttempt {
            group_id,
            workspace_id,
            note,
        } => {
            let note = note.trim().to_string();
            if note.is_empty() {
                return Err("Write what the attempt should change.".into());
            }
            let group = group(&shared.store, &group_id)?;
            if group.applied.is_some() || group.closed {
                return Err("This group of attempts is already finished.".into());
            }
            let attempt = group
                .attempts
                .iter()
                .find(|a| a.workspace_id == workspace_id)
                .ok_or("This copy is not one of the group's attempts.")?;
            if matches!(
                attempt.state,
                AttemptState::Running | AttemptState::Checking
            ) {
                return Err("This attempt is still at work.".into());
            }
            let copy = workspace::record(&shared.store, &workspace_id)?;
            let child = shared.session(&attempt.session_id)?;
            update_attempt(&shared.store, &group_id, &workspace_id, |a| {
                a.state = AttemptState::Running;
                a.check = None;
            });
            announce(shared, &group_id);
            let shared = shared.clone();
            let check = group.check_command.clone();
            tokio::spawn(async move {
                run_attempt(&shared, &group_id, copy, child, note, check).await;
            });
            Ok(ResponseData::Ok)
        }
        Command::DiscardAttempts { group_id } => {
            let group = group(&shared.store, &group_id)?;
            let all: Vec<String> = group
                .attempts
                .iter()
                .map(|a| a.workspace_id.clone())
                .collect();
            discard(shared, &group, &all).await;
            update_group(&shared.store, &group_id, |g| g.closed = true)?;
            announce(shared, &group_id);
            Ok(ResponseData::Ok)
        }
        Command::CreateIsolatedSubsession {
            parent_id,
            target,
            carry_changes,
        } => {
            let parent = shared.session(&parent_id)?;
            let info = parent.info();
            let (settings, _) = delegate::settings(&shared.store, Some(&info.project_path))?;
            let store = shared.clone();
            let data_dir = shared.data_dir.clone();
            let origin = info.project_path.clone();
            let owner = parent_id.clone();
            let made = blocking(move || {
                workspace::create(
                    &store.store,
                    &data_dir,
                    NewWorkspace {
                        origin: &origin,
                        owner_session_id: &owner,
                        label: "Subsession",
                        carry_changes,
                        attempt_group_id: None,
                        copy_skips: &settings.copy_skips,
                    },
                )
            })
            .await?;
            let child = shared
                .create_session(NewSession {
                    group_id: None,
                    project_path: made.path.clone(),
                    agent_id: None,
                    target,
                    parent: Some(parent),
                    kind: SessionKind::Subsession,
                    parent_call_id: None,
                    agent_type: None,
                    workspace_id: Some(made.id.clone()),
                })
                .await;
            let child = match child {
                Ok(child) => child,
                Err(error) => {
                    let store = shared.clone();
                    let _ =
                        blocking(move || workspace::delete(&store.store, &made, true, &scratch))
                            .await;
                    return Err(error);
                }
            };
            workspace::update(&shared.store, &made.id, |mut w| {
                w.session_id = Some(child.id.clone());
                Some(w)
            })?;
            changed(shared, &parent_id);
            Ok(ResponseData::Session {
                session: Box::new(child.snapshot()),
            })
        }
        _ => Err("Not a command about copies.".into()),
    }
}

/// Copies of attempt groups that were applied or discarded.
fn finished_copies(store: &Store) -> Result<Vec<String>, String> {
    Ok(groups(store)?
        .into_iter()
        .filter(|g| g.applied.is_some() || g.closed)
        .flat_map(|g| g.attempts.into_iter().map(|a| a.workspace_id))
        .collect())
}

/// A copy untouched this long gives its build output back: agents build inside their copy,
/// and finished copies kept gigabytes each. The next build there starts from scratch.
pub(crate) const IDLE_BUILD_MS: u64 = 24 * 60 * 60 * 1000;

/// Removes the build output of copies whose session has been idle for `idle_ms`.
/// Copies without a session, or running ones, are left alone. Returns the bytes freed.
pub(crate) async fn clean_idle_builds(shared: &Arc<Shared>, idle_ms: u64) -> Result<u64, String> {
    let now = now_ms();
    let idle: Vec<Workspace> = workspace::records(&shared.store)?
        .into_iter()
        .filter(|found| {
            let Some(id) = &found.session_id else {
                return false;
            };
            let Ok(session) = shared.session(id) else {
                return false;
            };
            let info = session.info();
            info.state != henia_protocol::SessionState::Running
                && now.saturating_sub(info.updated_at.max(found.created_at)) >= idle_ms
        })
        .collect();
    let scratch = scratch(shared);
    blocking(move || {
        let mut freed = 0;
        for found in &idle {
            if workspace::has_build_output(found, &scratch) {
                freed += workspace::clean_build(found, &scratch)?;
            }
        }
        Ok(freed)
    })
    .await
}

fn still_working(shared: &Arc<Shared>, found: &Workspace) -> Result<(), String> {
    if let Some(id) = &found.session_id {
        if let Ok(session) = shared.session(id) {
            if session.info().state == henia_protocol::SessionState::Running {
                return Err(format!(
                    "\"{}\" is still working. Try again when it has finished.",
                    found.label
                ));
            }
        }
    }
    Ok(())
}

/// A session whose copy was deleted has no folder to work in.
pub(crate) fn copy_is_there(
    shared: &Shared,
    info: &henia_protocol::SessionInfo,
) -> Result<(), String> {
    let Some(id) = &info.workspace_id else {
        return Ok(());
    };
    match workspace::record(&shared.store, id) {
        Ok(_) if Path::new(&info.project_path).is_dir() => Ok(()),
        _ => Err("This session worked in an isolated copy that was deleted, so it has no folder to work in. Start a new session instead.".into()),
    }
}

async fn apply(
    shared: &Arc<Shared>,
    found: Workspace,
    with_conflicts: bool,
) -> Result<ApplyOutcome, String> {
    still_working(shared, &found)?;
    let store = shared.clone();
    let scratch = scratch(shared);
    let owner = found.owner_session_id.clone();
    let outcome =
        blocking(move || workspace::apply(&store.store, &found, with_conflicts, &scratch)).await?;
    changed(shared, &owner);
    Ok(outcome)
}

fn changed(shared: &Shared, session_id: &str) {
    let _ = shared
        .events
        .send((session_id.to_string(), Event::WorkspacesChanged));
}

fn announce(shared: &Shared, group_id: &str) {
    if let Ok(group) = group(&shared.store, group_id) {
        let _ = shared
            .events
            .send((group.session_id.clone(), Event::AttemptsUpdated { group }));
    }
}

/// Stops the attempts' sessions and deletes their copies; failures are left as they are.
async fn discard(shared: &Arc<Shared>, group: &AttemptGroup, workspaces: &[String]) {
    for attempt in &group.attempts {
        if workspaces.contains(&attempt.workspace_id) {
            if let Ok(session) = shared.session(&attempt.session_id) {
                session.stop();
            }
        }
    }
    for id in workspaces {
        let Ok(found) = workspace::record(&shared.store, id) else {
            continue;
        };
        let store = shared.clone();
        let scratch = scratch(shared);
        let _ = blocking(move || workspace::delete(&store.store, &found, true, &scratch)).await;
    }
    changed(shared, &group.session_id);
}

// ---------------------------------------------------------------------------------------
// Groups

pub(crate) fn groups(store: &Store) -> Result<Vec<AttemptGroup>, String> {
    Ok(store.json_setting(GROUPS)?.unwrap_or_default())
}

/// Deleted sessions take their groups of attempts with them.
pub(crate) fn forget_sessions(
    store: &Store,
    ids: &std::collections::HashSet<String>,
) -> Result<(), String> {
    let _guard = lock(&GROUPS_LOCK);
    let mut all = groups(store)?;
    let before = all.len();
    all.retain(|g| !ids.contains(&g.session_id));
    if all.len() != before {
        store.set_json_setting(GROUPS, &all)?;
    }
    Ok(())
}

fn group(store: &Store, id: &str) -> Result<AttemptGroup, String> {
    groups(store)?
        .into_iter()
        .find(|g| g.id == id)
        .ok_or_else(|| "There are no such attempts.".to_string())
}

fn update_group(
    store: &Store,
    id: &str,
    change: impl FnOnce(&mut AttemptGroup),
) -> Result<AttemptGroup, String> {
    let _guard = lock(&GROUPS_LOCK);
    let mut all = groups(store)?;
    let group = all
        .iter_mut()
        .find(|g| g.id == id)
        .ok_or("There are no such attempts.")?;
    change(group);
    let group = group.clone();
    store.set_json_setting(GROUPS, &all)?;
    Ok(group)
}

fn update_attempt(
    store: &Store,
    group_id: &str,
    workspace_id: &str,
    change: impl FnOnce(&mut Attempt),
) {
    let _ = update_group(store, group_id, |g| {
        if let Some(attempt) = g
            .attempts
            .iter_mut()
            .find(|a| a.workspace_id == workspace_id)
        {
            change(attempt);
        }
    });
}

/// Nothing runs after a restart: attempts that were running or being checked stopped.
pub(crate) fn recover(store: &Store) -> Result<(), String> {
    let _guard = lock(&GROUPS_LOCK);
    let mut all = groups(store)?;
    let mut changed = false;
    for attempt in all.iter_mut().flat_map(|g| g.attempts.iter_mut()) {
        if matches!(
            attempt.state,
            AttemptState::Running | AttemptState::Checking
        ) {
            attempt.state = AttemptState::Stopped;
            changed = true;
        }
    }
    if changed {
        store.set_json_setting(GROUPS, &all)?;
    }
    Ok(())
}

struct Start {
    session_id: String,
    task: String,
    count: u32,
    check_command: Option<String>,
    targets: Vec<RunTarget>,
    carry_changes: bool,
    delete_others: bool,
}

async fn start(shared: &Arc<Shared>, start: Start) -> Result<AttemptGroup, String> {
    if !(2..=4).contains(&start.count) {
        return Err("Run 2 to 4 attempts.".into());
    }
    let task = start.task.trim().to_string();
    if task.is_empty() {
        return Err("Describe the task.".into());
    }
    let check_command = start
        .check_command
        .map(|c| c.trim().to_string())
        .filter(|c| !c.is_empty());
    let owner = shared.session(&start.session_id)?;
    let project = owner.info().project_path;
    let (settings, _) = delegate::settings(&shared.store, Some(&project))?;
    let group_id = new_id();
    let mut made: Vec<(Workspace, Arc<crate::agent::Session>)> = Vec::new();
    let mut failure = None;
    for n in 0..start.count as usize {
        let label = format!("Attempt {}", n + 1);
        let store = shared.clone();
        let data_dir = shared.data_dir.clone();
        let origin = project.clone();
        let owner_id = start.session_id.clone();
        let skips = settings.copy_skips.clone();
        let group = group_id.clone();
        let carry = start.carry_changes;
        let label_for_copy = label.clone();
        let created = blocking(move || {
            workspace::create(
                &store.store,
                &data_dir,
                NewWorkspace {
                    origin: &origin,
                    owner_session_id: &owner_id,
                    label: &label_for_copy,
                    carry_changes: carry,
                    attempt_group_id: Some(&group),
                    copy_skips: &skips,
                },
            )
        })
        .await;
        let copy = match created {
            Ok(copy) => copy,
            Err(error) => {
                failure = Some(error);
                break;
            }
        };
        let target = start.targets.get(n).or(start.targets.first()).cloned();
        let child = shared
            .create_session(NewSession {
                group_id: None,
                project_path: copy.path.clone(),
                agent_id: None,
                target,
                parent: Some(owner.clone()),
                kind: SessionKind::Subsession,
                parent_call_id: None,
                agent_type: None,
                workspace_id: Some(copy.id.clone()),
            })
            .await;
        match child {
            Ok(child) => {
                child.set_title(format!("{label}: {}", short(&task)));
                let copy = workspace::update(&shared.store, &copy.id, |mut w| {
                    w.session_id = Some(child.id.clone());
                    Some(w)
                })?
                .unwrap_or(copy);
                made.push((copy, child));
            }
            Err(error) => {
                let store = shared.clone();
                let scratch = scratch(shared);
                let _ =
                    blocking(move || workspace::delete(&store.store, &copy, true, &scratch)).await;
                failure = Some(error);
                break;
            }
        }
    }
    if let Some(error) = failure {
        for (copy, _) in made {
            let store = shared.clone();
            let scratch = scratch(shared);
            let _ = blocking(move || workspace::delete(&store.store, &copy, true, &scratch)).await;
        }
        return Err(error);
    }
    let group = AttemptGroup {
        id: group_id.clone(),
        session_id: start.session_id.clone(),
        task: task.clone(),
        check_command: check_command.clone(),
        delete_others: start.delete_others,
        attempts: made
            .iter()
            .map(|(copy, child)| Attempt {
                workspace_id: copy.id.clone(),
                session_id: child.id.clone(),
                label: copy.label.clone(),
                state: AttemptState::Running,
                engine: engine_text(&child.info()),
                report: None,
                diff: None,
                check: None,
                cost_usd: 0.0,
                tokens: 0,
            })
            .collect(),
        applied: None,
        closed: false,
        created_at: now_ms(),
    };
    {
        let _guard = lock(&GROUPS_LOCK);
        let mut all = groups(&shared.store)?;
        all.push(group.clone());
        shared.store.set_json_setting(GROUPS, &all)?;
    }
    changed(shared, &start.session_id);
    announce(shared, &group_id);
    for (copy, child) in made {
        let shared = shared.clone();
        let task = task.clone();
        let check = check_command.clone();
        let group_id = group_id.clone();
        tokio::spawn(async move {
            run_attempt(&shared, &group_id, copy, child, task, check).await;
        });
    }
    Ok(group)
}

fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() > 40 {
        format!("{}...", line.chars().take(40).collect::<String>())
    } else {
        line.to_string()
    }
}

fn engine_text(info: &henia_protocol::SessionInfo) -> String {
    match (&info.engine.agent_name, &info.model) {
        (Some(agent), Some(model)) => format!("{agent}, {model}"),
        (Some(agent), None) => agent.clone(),
        (None, Some(model)) => model.clone(),
        (None, None) => target_text(&RunTarget::Inherit),
    }
}

async fn run_attempt(
    shared: &Arc<Shared>,
    group_id: &str,
    copy: Workspace,
    child: Arc<crate::agent::Session>,
    task: String,
    check: Option<String>,
) {
    let result = child
        .run_to_end(task, None, &CancellationToken::new(), None)
        .await;
    let (state, report) = match result {
        Ok(text) => (AttemptState::Done, text),
        Err(error) if error == "Stopped." => (AttemptState::Stopped, error),
        Err(error) => (AttemptState::Failed, error),
    };
    let checking = check.is_some() && state == AttemptState::Done;
    update_attempt(&shared.store, group_id, &copy.id, |a| {
        a.report = Some(report.clone());
        a.engine = engine_text(&child.info());
        a.state = if checking {
            AttemptState::Checking
        } else {
            a.state
        };
    });
    announce(shared, group_id);
    let store = shared.clone();
    let scratch = scratch(shared);
    let for_diff = copy.clone();
    let diff = blocking(move || workspace::diff(&for_diff, &scratch))
        .await
        .ok();
    let check = match check {
        Some(command) if checking => {
            let folder = Path::new(&copy.path);
            let sandbox = shared.sandbox_in(&copy.origin_path, folder, &copy.owner_session_id);
            Some(run_check_for(&command, folder, CHECK_TIMEOUT, &sandbox).await)
        }
        _ => None,
    };
    let (cost_usd, tokens) = spending(&store.store, &child.id);
    update_attempt(&store.store, group_id, &copy.id, |a| {
        a.state = state;
        a.diff = diff;
        a.check = check;
        a.cost_usd = cost_usd;
        a.tokens = tokens;
    });
    changed(shared, &copy.owner_session_id);
    announce(shared, group_id);
}

/// What the attempt's session and its children spent.
fn spending(store: &Store, session_id: &str) -> (f64, u64) {
    let sessions = store.load_sessions().unwrap_or_default();
    let family = usage::subtree(&sessions, session_id);
    let records = store.usage().unwrap_or_default();
    let totals = usage::totals(records.iter().filter(|r| family.contains(&r.session_id)));
    (totals.cost_usd, totals.input_tokens + totals.output_tokens)
}

/// Runs the user's check command in the copy. The user typed it, so it runs without asking,
/// in the copy only, with a time limit.
pub(crate) async fn run_check_for(
    command: &str,
    folder: &Path,
    limit: Duration,
    sandbox: &crate::sandbox::Sandbox,
) -> CheckResult {
    let started = Instant::now();
    let isolated = sandbox.command(crate::tools::shell_command(command)).await;
    let mut process = match isolated {
        Ok(process) => process,
        Err(output) => {
            return CheckResult {
                command: command.to_string(),
                passed: false,
                exit_code: None,
                output,
                duration_ms: 0,
            }
        }
    };
    process
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let finish = |passed: bool, exit_code: Option<i32>, output: String| CheckResult {
        command: command.to_string(),
        passed,
        exit_code,
        output: tail(&output),
        duration_ms: started.elapsed().as_millis() as u64,
    };
    let mut child =
        match crate::process::spawn(&mut process, henia_protocol::ProcessKind::Command, "check") {
            Ok(child) => child,
            Err(error) => return finish(false, None, format!("Cannot start the check: {error}")),
        };
    let pid = child.id();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    // Both streams at once, keeping only the end: a noisy check cannot fill the memory.
    let read = async {
        let (out, err) = tokio::join!(read_tail(stdout), read_tail(stderr));
        let mut out = out;
        out.extend(err);
        out
    };
    let waited = tokio::time::timeout(limit, async {
        let (output, status) = tokio::join!(read, child.wait());
        (output, status)
    })
    .await;
    match waited {
        Ok((output, Ok(status))) => {
            let text = String::from_utf8_lossy(&output).to_string();
            finish(status.success(), status.code(), text)
        }
        Ok((output, Err(error))) => finish(
            false,
            None,
            format!("{}\n{error}", String::from_utf8_lossy(&output)),
        ),
        Err(_) => {
            if let Some(pid) = pid {
                crate::tools::kill_tree(pid).await;
            }
            finish(
                false,
                None,
                format!(
                    "The check took longer than {} minutes and was stopped.",
                    limit.as_secs().div_ceil(60)
                ),
            )
        }
    }
}

/// Reads a stream to its end, keeping its last bytes only.
pub(crate) async fn read_tail(stream: Option<impl tokio::io::AsyncRead + Unpin>) -> Vec<u8> {
    const KEEP: usize = 64 * 1024;
    let Some(mut stream) = stream else {
        return Vec::new();
    };
    let mut kept = Vec::new();
    let mut chunk = vec![0u8; 8192];
    while let Ok(n) = stream.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        kept.extend_from_slice(&chunk[..n]);
        if kept.len() > KEEP * 2 {
            kept.drain(..kept.len() - KEEP);
        }
    }
    if kept.len() > KEEP {
        kept.drain(..kept.len() - KEEP);
    }
    kept
}

fn tail(text: &str) -> String {
    let count = text.chars().count();
    if count <= CHECK_OUTPUT_CHARS {
        return text.to_string();
    }
    let rest: String = text.chars().skip(count - CHECK_OUTPUT_CHARS).collect();
    format!("...\n{rest}")
}

/// A copy for a child the `delegate` tool starts.
pub(crate) async fn make_copy(
    shared: &Arc<Shared>,
    origin: &str,
    owner: &str,
    label: &str,
    copy_skips: Vec<String>,
) -> Result<Workspace, String> {
    let store = shared.clone();
    let data_dir = shared.data_dir.clone();
    let (origin, owner, label) = (origin.to_string(), owner.to_string(), label.to_string());
    let made = blocking(move || {
        workspace::create(
            &store.store,
            &data_dir,
            NewWorkspace {
                origin: &origin,
                owner_session_id: &owner,
                label: &label,
                carry_changes: false,
                attempt_group_id: None,
                copy_skips: &copy_skips,
            },
        )
    })
    .await?;
    changed(shared, &made.owner_session_id);
    Ok(made)
}

pub(crate) async fn drop_copy(shared: &Arc<Shared>, copy: Workspace) {
    let store = shared.clone();
    let scratch = scratch(shared);
    let _ = blocking(move || workspace::delete(&store.store, &copy, true, &scratch)).await;
}

/// What the `delegate` tool tells the parent about a child's copy when the child ended.
pub(crate) async fn copy_report(shared: &Arc<Shared>, copy: &Workspace) -> String {
    let store = shared.clone();
    let scratch = scratch(shared);
    let copy = copy.clone();
    let status: Result<WorkspaceStatus, String> = blocking(move || {
        let copy = workspace::record(&store.store, &copy.id)?;
        workspace::snapshot(&copy, &scratch)?;
        Ok(workspace::status(copy, false, &scratch))
    })
    .await;
    changed(
        shared,
        &status
            .as_ref()
            .map(|s| s.workspace.owner_session_id.clone())
            .unwrap_or_default(),
    );
    match status {
        Ok(status) if status.changed_files > 0 => format!(
            "\nIt worked in an isolated copy and changed {} file(s) there; the main folder does \
             not have them yet. The user applies or deletes the copy (\"{}\") from the list of \
             copies. Do not make the same changes again in the main folder.",
            status.changed_files, status.workspace.label
        ),
        Ok(_) => "\nIt worked in an isolated copy and changed no files.".into(),
        Err(error) => format!("\nIts isolated copy could not be read: {error}"),
    }
}
