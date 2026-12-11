//! What a session started and left: running processes with the ports they listen on, the
//! app it opened and its temporary files. Only what carries the session's mark is listed
//! or stopped, never another program of the computer.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use henia_protocol::SessionKind;

use crate::app::Shared;
use crate::process::{self, Left};

/// The session and its subagents. Subsessions are sessions of their own, with their own
/// footprint: cleaning up after the parent must not stop what they are working with.
pub(crate) fn family(shared: &Shared, session_id: &str) -> HashSet<String> {
    let mut ids = HashSet::from([session_id.to_string()]);
    let all = shared.store.load_sessions().unwrap_or_default();
    // Parents come before their children.
    for info in crate::deletion::family(&all, session_id) {
        if info.kind == SessionKind::Subagent
            && info.parent_id.as_ref().is_some_and(|p| ids.contains(p))
        {
            ids.insert(info.id);
        }
    }
    ids
}

/// Size of a folder, links not followed. Bounded: it is only shown.
fn size(folder: &Path) -> (u64, u64) {
    let (mut files, mut bytes, mut seen) = (0u64, 0u64, 0u32);
    let mut stack = vec![folder.to_path_buf()];
    while let Some(folder) = stack.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            seen += 1;
            if seen > 50_000 {
                return (files, bytes);
            }
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (files, bytes)
}

/// The temporary folders of these sessions that hold something, and the browser profiles
/// in the temporary folder their processes use.
fn temporary(ids: &HashSet<String>, left: &[Left]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = ids
        .iter()
        .map(|id| process::session_tmp(id))
        .filter(|dir| std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some()))
        .collect();
    out.extend(
        left.iter()
            .filter(|p| !p.users)
            .filter_map(|p| p.temp.clone()),
    );
    out.sort();
    out.dedup();
    out
}

fn line(p: &Left) -> String {
    let mut text = format!(
        "- pid {} {} ({} MB",
        p.pid,
        p.name,
        p.memory_bytes / 1_048_576
    );
    if !p.ports.is_empty() {
        let ports: Vec<String> = p.ports.iter().map(u16::to_string).collect();
        text.push_str(&format!(", listens on {}", ports.join(", ")));
    }
    if let Some(parent) = p.parent {
        text.push_str(&format!(", parent {parent}"));
    }
    text.push(')');
    if p.users {
        text.push_str(" [the user's program: not stopped with the rest]");
    }
    text
}

/// The footprint as text. Blocking: it reads the process list.
pub(crate) fn report(ids: &HashSet<String>, app_open: bool) -> String {
    let left = process::left(ids);
    let temp = temporary(ids, &left);
    if left.is_empty() && temp.is_empty() && !app_open {
        return "This session has left nothing running and no temporary files.".into();
    }
    let mut text = String::new();
    if !left.is_empty() {
        text.push_str("Running:\n");
        for p in &left {
            text.push_str(&line(p));
            text.push('\n');
        }
    }
    if app_open {
        text.push_str("The app opened with app_open is still open.\n");
    }
    if !temp.is_empty() {
        text.push_str("Temporary files:\n");
        for dir in &temp {
            let (files, bytes) = size(dir);
            text.push_str(&format!(
                "- {} ({files} files, {} MB)\n",
                dir.display(),
                bytes / 1_048_576
            ));
        }
    }
    text
}

/// Stops what the sessions left. With `only`, those processes and their children; without,
/// all of it and the temporary files. Returns what was done. Blocking.
pub(crate) fn stop(ids: &HashSet<String>, only: Option<&[u32]>) -> String {
    let left = process::left(ids);
    // The user's own programs are not stopped, whatever is asked for.
    let mut chosen: HashSet<u32> = left
        .iter()
        .filter(|p| !p.users && only.is_none_or(|pids| pids.contains(&p.pid)))
        .map(|p| p.pid)
        .collect();
    // Parents come first in the list, so one pass takes the children along.
    if only.is_some() {
        for p in &left {
            if !p.users && p.parent.is_some_and(|parent| chosen.contains(&parent)) {
                chosen.insert(p.pid);
            }
        }
    }
    let temp = temporary(ids, &left);
    let stopping: Vec<&Left> = left.iter().filter(|p| chosen.contains(&p.pid)).collect();
    process::stop_left(&stopping);
    let mut text = format!("Stopped {} processes.", stopping.len());
    if let Some(pids) = only {
        let users: Vec<String> = left
            .iter()
            .filter(|p| p.users && pids.contains(&p.pid))
            .map(|p| p.pid.to_string())
            .collect();
        if !users.is_empty() {
            text.push_str(&format!(
                " Not stopped, they are the user's own programs: {}.",
                users.join(", ")
            ));
        }
        let foreign: Vec<String> = pids
            .iter()
            .filter(|pid| !left.iter().any(|p| p.pid == **pid))
            .map(u32::to_string)
            .collect();
        if !foreign.is_empty() {
            text.push_str(&format!(
                " Not stopped, they are not this session's: {}.",
                foreign.join(", ")
            ));
        }
        return text;
    }
    // A stopped program needs a moment to let go of its files.
    let mut removed = 0;
    for attempt in 0..10 {
        let busy = temp.iter().filter(|dir| dir.exists()).any(|dir| {
            let gone = std::fs::remove_dir_all(dir).is_ok();
            removed += u32::from(gone);
            !gone
        });
        if !busy {
            break;
        }
        if attempt < 9 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    if !temp.is_empty() {
        text.push_str(&format!(
            " Removed {removed} of {} temporary folders.",
            temp.len()
        ));
    }
    text
}

/// Everything of these sessions, for the user's button and for a deleted session.
pub(crate) async fn clean(shared: &Arc<Shared>, ids: HashSet<String>) {
    let jobs = ids.clone();
    let _ = tokio::task::spawn_blocking(move || {
        crate::wait::stop_jobs_of(&jobs);
        stop(&jobs, None)
    })
    .await;
    if shared.eyes.owner().is_some_and(|s| ids.contains(&s)) {
        shared.eyes.close().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temporary_files_of_a_session_are_listed_and_removed() {
        let id = crate::new_id();
        let ids = HashSet::from([id.clone()]);
        let tmp = process::session_tmp(&id);
        assert!(report(&ids, false).contains("nothing running"));
        std::fs::create_dir_all(tmp.join("profile")).unwrap();
        std::fs::write(tmp.join("profile/data"), "x").unwrap();
        let listed = report(&ids, false);
        let done = stop(&ids, None);
        assert!(listed.contains(&id), "{listed}");
        assert!(done.contains("1 of 1"), "{done}");
        assert!(!tmp.exists());
        assert!(stop(&ids, Some(&[std::process::id()])).contains("not this session's"));
    }
}
