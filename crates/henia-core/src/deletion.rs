//! Deleting and archiving sessions.
//!
//! A delete takes the session with its subsessions and subagents. It stops them and what
//! they started, and marks them deleted: the lists no longer show them. When the undo
//! window ends they are purged: their copies, messages, events, branches, checkpoints,
//! search entries and attachments go, tasks that ran in them go, tasks that made a new
//! session per run only lose the link, and usage stays in the totals without naming them.
//! A session marked deleted at a restart is purged then.
//!
//! An archived session keeps everything; it is only left out of the lists.

use std::collections::HashSet;
use std::sync::Arc;

use henia_protocol::{
    Command, DeletePreview, Event, ResponseData, SessionInfo, SessionKind, SessionState, TaskMode,
    UnmergedCopy, Workspace,
};

use crate::app::Shared;
use crate::{lock, workspace};

/// How long a deleted session can be brought back, in milliseconds.
pub(crate) const UNDO_MS: u64 = 8_000;

/// Held by a purge and by an undo: an undo either comes first and keeps the session, or
/// finds it gone.
static PURGING: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    match command {
        Command::PreviewDeleteSession { session_id } => Ok(ResponseData::DeletePreview {
            preview: preview(shared, &session_id).await?,
        }),
        Command::DeleteSession { session_id, force } => {
            let undo_until = delete(shared, &session_id, force).await?;
            Ok(ResponseData::SessionDeleted { undo_until })
        }
        Command::UndoDeleteSession { session_id } => {
            undo(shared, &session_id)?;
            Ok(ResponseData::Ok)
        }
        Command::ArchiveSession { session_id } => {
            archive(shared, &session_id)?;
            Ok(ResponseData::Ok)
        }
        Command::UnarchiveSession { session_id } => {
            unarchive(shared, &session_id)?;
            Ok(ResponseData::Ok)
        }
        _ => Err("Not a command for deleting or archiving sessions.".into()),
    }
}

/// The session and everything started from it, the session first. Found in the store:
/// children that are not loaded count too.
fn family(all: &[SessionInfo], id: &str) -> Vec<SessionInfo> {
    let Some(root) = all.iter().find(|s| s.id == id) else {
        return Vec::new();
    };
    let mut out = vec![root.clone()];
    let mut at = 0;
    while at < out.len() {
        let parent = out[at].id.clone();
        for child in all
            .iter()
            .filter(|s| s.parent_id.as_deref() == Some(&parent))
        {
            if !out.iter().any(|s| s.id == child.id) {
                out.push(child.clone());
            }
        }
        at += 1;
    }
    out
}

/// The family of a session that is not deleted.
fn live_family(shared: &Shared, id: &str) -> Result<Vec<SessionInfo>, String> {
    let all = shared.store.load_sessions()?;
    let found = family(&all, id);
    match found.first() {
        Some(root) if root.deleted_at.is_none() => Ok(found),
        _ => Err("This session does not exist.".into()),
    }
}

fn ids_of(family: &[SessionInfo]) -> HashSet<String> {
    family.iter().map(|s| s.id.clone()).collect()
}

/// The copies these sessions made or work in.
fn copies_of(shared: &Shared, ids: &HashSet<String>) -> Vec<Workspace> {
    workspace::records(&shared.store)
        .unwrap_or_default()
        .into_iter()
        .filter(|w| {
            ids.contains(&w.owner_session_id)
                || w.session_id.as_ref().is_some_and(|s| ids.contains(s))
        })
        .collect()
}

/// Copies with work not merged, and why the delete cannot happen now.
async fn check(shared: &Arc<Shared>, ids: &HashSet<String>) -> (Vec<UnmergedCopy>, Option<String>) {
    let merging = crate::merge_queue::items(&shared.store)
        .unwrap_or_default()
        .into_iter()
        .find(|i| {
            crate::merge_queue::merging(i)
                && (ids.contains(&i.owner_session_id)
                    || i.session_id.as_ref().is_some_and(|s| ids.contains(s)))
        });
    let blocked = merging.map(|i| {
        format!(
            "\"{}\" is being merged now. Delete the session when the merge has ended.",
            i.label
        )
    });
    let copies = copies_of(shared, ids);
    let scratch = crate::attempts::scratch(shared);
    let unmerged = tokio::task::spawn_blocking(move || {
        copies
            .into_iter()
            .map(|w| workspace::status(w, false, &scratch))
            .filter(|s| s.exists && s.unapplied)
            .map(|s| UnmergedCopy {
                workspace_id: s.workspace.id,
                label: s.workspace.label,
                changed_files: s.changed_files,
            })
            .collect()
    })
    .await
    .unwrap_or_default();
    (unmerged, blocked)
}

fn busy(info: &SessionInfo) -> bool {
    matches!(
        info.state,
        SessionState::Running | SessionState::WaitingForUser | SessionState::WaitingForLimit
    )
}

async fn preview(shared: &Arc<Shared>, id: &str) -> Result<DeletePreview, String> {
    let family = live_family(shared, id)?;
    let ids = ids_of(&family);
    let (unmerged, blocked) = check(shared, &ids).await;
    let tasks = crate::schedule::load(&shared.store)
        .iter()
        .filter(|s| s.mode == TaskMode::Continue && ids.contains(&s.session_id))
        .count();
    let count = |kind: SessionKind| family[1..].iter().filter(|s| s.kind == kind).count() as u32;
    Ok(DeletePreview {
        session_id: id.to_string(),
        title: family[0].title.clone(),
        subsessions: count(SessionKind::Subsession),
        subagents: count(SessionKind::Subagent),
        running: family.iter().any(busy),
        tasks: tasks as u32,
        unmerged,
        blocked,
    })
}

/// Marks the family deleted and stops it. Returns until when it can be brought back.
async fn delete(shared: &Arc<Shared>, id: &str, force: bool) -> Result<u64, String> {
    let family = live_family(shared, id)?;
    let ids = ids_of(&family);
    let (unmerged, blocked) = check(shared, &ids).await;
    if let Some(reason) = blocked {
        return Err(reason);
    }
    if !unmerged.is_empty() && !force {
        let names: Vec<String> = unmerged
            .iter()
            .map(|c| format!("\"{}\"", c.label))
            .collect();
        return Err(format!(
            "{} {} work not merged into the project. Merge it first, or delete the session with \
             these changes.",
            names.join(", "),
            if names.len() == 1 { "holds" } else { "hold" }
        ));
    }
    let stamp = shared.clock.now_ms();
    for info in &family {
        let session = shared.session(&info.id)?;
        session.stop();
        session.shut_agent().await;
        session.mark(|i| i.deleted_at = Some(stamp));
    }
    stop_processes(shared, &ids).await;
    let undo_until = stamp + UNDO_MS;
    let later = shared.clone();
    let root = id.to_string();
    tokio::spawn(async move {
        later.clock.sleep_until(undo_until).await;
        let shared = later.clone();
        let _ =
            tokio::task::spawn_blocking(move || purge(&shared, &root, Some(stamp), force)).await;
    });
    Ok(undo_until)
}

/// What the sessions started and left running: background commands, the app the agent
/// looked at, the browser it worked in.
async fn stop_processes(shared: &Arc<Shared>, ids: &HashSet<String>) {
    let jobs = ids.clone();
    let _ = tokio::task::spawn_blocking(move || crate::wait::stop_jobs_of(&jobs)).await;
    crate::hardware::release(ids);
    if shared.eyes.owner().is_some_and(|s| ids.contains(&s)) {
        shared.eyes.close().await;
    }
    if shared.browser.user().is_some_and(|s| ids.contains(&s)) {
        shared.browser.stop().await;
    }
}

fn undo(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let _guard = lock(&PURGING);
    let all = shared.store.load_sessions()?;
    let found = family(&all, id);
    let Some(stamp) = found.first().and_then(|s| s.deleted_at) else {
        return Err("The session is gone: it can no longer be brought back.".into());
    };
    for info in found.iter().filter(|s| s.deleted_at == Some(stamp)) {
        shared.session(&info.id)?.mark(|i| i.deleted_at = None);
    }
    Ok(())
}

/// Removes the family for good. `stamp`: the delete this purge belongs to; a session
/// brought back, or deleted again since, is left alone. `None` purges whatever is marked.
pub(crate) fn purge(shared: &Arc<Shared>, id: &str, stamp: Option<u64>, force: bool) {
    let _guard = lock(&PURGING);
    let Ok(all) = shared.store.load_sessions() else {
        return;
    };
    let found = family(&all, id);
    let Some(root_stamp) = found.first().and_then(|s| s.deleted_at) else {
        return;
    };
    if stamp.is_some_and(|s| s != root_stamp) {
        return;
    }
    let family: Vec<SessionInfo> = found
        .into_iter()
        .filter(|s| s.deleted_at.is_some())
        .collect();
    let ids = ids_of(&family);
    let store = &shared.store;
    // A copy that still holds work stays as a leftover unless the user said to delete it.
    let scratch = crate::attempts::scratch(shared);
    for copy in copies_of(shared, &ids) {
        let _ = workspace::delete(store, &copy, force, &scratch);
    }
    let _ = crate::attempts::forget_sessions(store, &ids);
    let _ = crate::merge_queue::forget_sessions(store, &ids);
    {
        let _guard = lock(&shared.schedules_lock);
        if let Ok((removed, changed)) = crate::schedule::forget_sessions(store, &ids) {
            for schedule in removed {
                let _ = shared.events.send((
                    schedule.session_id,
                    Event::ScheduleRemoved {
                        schedule_id: schedule.id,
                    },
                ));
            }
            for schedule in changed {
                let _ = shared.events.send((
                    schedule.session_id.clone(),
                    Event::ScheduleUpdated { schedule },
                ));
            }
        }
    }
    shared.schedules_changed.notify_one();
    let _ = store.unlink_usage(&ids);
    lock(&shared.claims).retain(|_, owner| !ids.contains(owner));
    for info in &family {
        let _ = std::fs::remove_dir_all(crate::attachments::folder(&shared.data_dir, &info.id));
        let _ = store.purge_session(&info.id);
        if let Some(parent) = info
            .parent_id
            .as_deref()
            .and_then(|p| shared.loaded_session(p))
        {
            parent.remove_child(&info.id);
        }
        shared.forget_session(&info.id);
    }
    // File states no checkpoint points to any more.
    let _ = store.clean_checkpoints(&shared.data_dir);
}

/// Sessions a delete left marked when Henia closed or crashed in the undo window.
pub(crate) fn purge_leftovers(shared: &Arc<Shared>) {
    let Ok(all) = shared.store.load_sessions() else {
        return;
    };
    let roots: Vec<String> = all
        .iter()
        .filter(|s| s.deleted_at.is_some())
        .filter(|s| {
            let parent = s
                .parent_id
                .as_deref()
                .and_then(|p| all.iter().find(|x| x.id == p));
            parent.is_none_or(|p| p.deleted_at.is_none())
        })
        .map(|s| s.id.clone())
        .collect();
    for root in roots {
        purge(shared, &root, None, false);
    }
}

fn archive(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let family = live_family(shared, id)?;
    let now = shared.clock.now_ms();
    for info in &family {
        let session = shared.session(&info.id)?;
        session.stop();
        if info.archived_at.is_none() {
            session.mark(|i| i.archived_at = Some(now));
        }
    }
    // Nothing of an archived session keeps a board, a broker or a simulator.
    crate::hardware::release(&family.iter().map(|s| s.id.clone()).collect());
    Ok(())
}

/// Brings back the session with its children, and the sessions it was started from, so
/// that it is listed where it belongs.
fn unarchive(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    let all = shared.store.load_sessions()?;
    let family = live_family(shared, id)?;
    let mut back = family;
    let mut parent = back[0].parent_id.clone();
    while let Some(p) = parent {
        let Some(info) = all.iter().find(|s| s.id == p) else {
            break;
        };
        parent = info.parent_id.clone();
        back.push(info.clone());
    }
    for info in back.iter().filter(|s| s.archived_at.is_some()) {
        shared.session(&info.id)?.mark(|i| i.archived_at = None);
    }
    // Tasks that waited while it was archived.
    shared.schedules_changed.notify_one();
    Ok(())
}
