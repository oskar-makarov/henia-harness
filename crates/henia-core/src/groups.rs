//! Project groups: named folders of sessions in the sidebar, such as "Work" or "Freelance".
//!
//! A group only lists sessions. Deleting it never deletes a session: they go back to the
//! ungrouped list. A child session (subsession or subagent) is always in its root's group.

use std::sync::Arc;

use henia_protocol::{ProjectGroup, SessionInfo};
use rusqlite::{params, OptionalExtension};

use crate::app::Shared;
use crate::store::Store;
use crate::{lock, new_id, now_ms};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS project_groups (
    id TEXT PRIMARY KEY, name TEXT NOT NULL, position INTEGER NOT NULL,
    collapsed INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL);
";

/// Longest group name, in characters.
const MAX_NAME: usize = 60;

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

fn clean_name(name: &str) -> Result<String, String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("A project needs a name.".into());
    }
    if name.chars().count() > MAX_NAME {
        return Err(format!("A project name has {MAX_NAME} characters at most."));
    }
    Ok(name)
}

/// Every group, in sidebar order.
pub fn list(store: &Store) -> Result<Vec<ProjectGroup>, String> {
    let conn = lock(&store.conn);
    let mut statement = conn
        .prepare(
            "SELECT id, name, position, collapsed, created_at FROM project_groups \
             ORDER BY position, created_at",
        )
        .map_err(err)?;
    let rows = statement
        .query_map([], |row| {
            Ok(ProjectGroup {
                id: row.get(0)?,
                name: row.get(1)?,
                order: row.get::<_, i64>(2)?.max(0) as u32,
                collapsed: row.get::<_, i64>(3)? != 0,
                created_at: row.get::<_, i64>(4)?.max(0) as u64,
            })
        })
        .map_err(err)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(err)
}

fn exists(store: &Store, id: &str) -> Result<bool, String> {
    Ok(lock(&store.conn)
        .query_row(
            "SELECT 1 FROM project_groups WHERE id = ?1",
            params![id],
            |_| Ok(()),
        )
        .optional()
        .map_err(err)?
        .is_some())
}

fn known(store: &Store, id: &str) -> Result<(), String> {
    if exists(store, id)? {
        Ok(())
    } else {
        Err("This project does not exist any more.".into())
    }
}

/// Adds a group after the others.
pub fn create(store: &Store, name: &str) -> Result<ProjectGroup, String> {
    let name = clean_name(name)?;
    let conn = lock(&store.conn);
    let position: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(position) + 1, 0) FROM project_groups",
            [],
            |row| row.get(0),
        )
        .map_err(err)?;
    let group = ProjectGroup {
        id: new_id(),
        name,
        order: position.max(0) as u32,
        collapsed: false,
        created_at: now_ms(),
    };
    conn.execute(
        "INSERT INTO project_groups (id, name, position, collapsed, created_at) \
         VALUES (?1, ?2, ?3, 0, ?4)",
        params![group.id, group.name, position, group.created_at as i64],
    )
    .map_err(err)?;
    Ok(group)
}

pub fn rename(store: &Store, id: &str, name: &str) -> Result<(), String> {
    let name = clean_name(name)?;
    known(store, id)?;
    lock(&store.conn)
        .execute(
            "UPDATE project_groups SET name = ?2 WHERE id = ?1",
            params![id, name],
        )
        .map_err(err)?;
    Ok(())
}

pub fn set_collapsed(store: &Store, id: &str, collapsed: bool) -> Result<(), String> {
    known(store, id)?;
    lock(&store.conn)
        .execute(
            "UPDATE project_groups SET collapsed = ?2 WHERE id = ?1",
            params![id, collapsed as i64],
        )
        .map_err(err)?;
    Ok(())
}

/// Puts the named groups first, in that order; the rest keep their order after them.
/// Unknown ids are ignored.
pub fn reorder(store: &Store, ids: &[String]) -> Result<(), String> {
    let groups = list(store)?;
    let mut order: Vec<&str> = ids
        .iter()
        .map(String::as_str)
        .filter(|id| groups.iter().any(|g| g.id == *id))
        .collect();
    order.dedup();
    for group in &groups {
        if !order.contains(&group.id.as_str()) {
            order.push(&group.id);
        }
    }
    let mut conn = lock(&store.conn);
    let tx = conn.transaction().map_err(err)?;
    for (position, id) in order.iter().enumerate() {
        tx.execute(
            "UPDATE project_groups SET position = ?2 WHERE id = ?1",
            params![id, position as i64],
        )
        .map_err(err)?;
    }
    tx.commit().map_err(err)
}

/// The session whose tree `id` is in: itself, or the top of its chain of parents.
fn root_of(sessions: &[SessionInfo], id: &str) -> String {
    let mut current = id.to_string();
    // A broken chain or a cycle must not hang: no tree is deeper than the session count.
    for _ in 0..=sessions.len() {
        match sessions
            .iter()
            .find(|s| s.id == current)
            .and_then(|s| s.parent_id.clone())
        {
            Some(parent) if sessions.iter().any(|s| s.id == parent) => current = parent,
            _ => break,
        }
    }
    current
}

/// `root` and every session below it.
fn tree(sessions: &[SessionInfo], root: &str) -> Vec<String> {
    let mut ids = vec![root.to_string()];
    let mut i = 0;
    while i < ids.len() {
        for s in sessions {
            if s.parent_id.as_deref() == Some(ids[i].as_str()) && !ids.contains(&s.id) {
                ids.push(s.id.clone());
            }
        }
        i += 1;
    }
    ids
}

/// Moves the tree of the session into the group, or out of every group with `None`.
pub(crate) fn move_session(
    shared: &Arc<Shared>,
    session_id: &str,
    group_id: Option<String>,
) -> Result<(), String> {
    if let Some(group) = &group_id {
        known(&shared.store, group)?;
    }
    let sessions = shared.store.load_sessions()?;
    if !sessions.iter().any(|s| s.id == session_id) {
        return Err("This session does not exist.".into());
    }
    let root = root_of(&sessions, session_id);
    for id in tree(&sessions, &root) {
        let current = sessions.iter().find(|s| s.id == id);
        if current.is_some_and(|s| s.group_id != group_id) {
            shared.session(&id)?.set_group(group_id.clone());
        }
    }
    Ok(())
}

/// Deletes the group; its sessions go back to the ungrouped list.
pub(crate) fn delete(shared: &Arc<Shared>, id: &str) -> Result<(), String> {
    known(&shared.store, id)?;
    for session in shared.store.load_sessions()? {
        if session.group_id.as_deref() == Some(id) {
            shared.session(&session.id)?.set_group(None);
        }
    }
    lock(&shared.store.conn)
        .execute("DELETE FROM project_groups WHERE id = ?1", params![id])
        .map_err(err)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(id: &str, parent: Option<&str>) -> SessionInfo {
        SessionInfo {
            parent_id: parent.map(str::to_string),
            ..serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "project_path": "", "state": "idle", "permission_mode": "ask",
                "provider_id": null, "model": null, "model_info": null, "context_tokens": 0,
                "last_error": null, "created_at": 0, "updated_at": 0
            }))
            .unwrap()
        }
    }

    #[test]
    fn a_child_moves_with_its_whole_tree() {
        let sessions = vec![
            info("a", None),
            info("b", Some("a")),
            info("c", Some("b")),
            info("d", Some("a")),
            info("x", None),
        ];
        assert_eq!(root_of(&sessions, "c"), "a");
        assert_eq!(root_of(&sessions, "x"), "x");
        assert_eq!(tree(&sessions, "a"), ["a", "b", "d", "c"]);
        // A parent that is gone: the child is the top of its own tree.
        assert_eq!(root_of(&[info("o", Some("gone"))], "o"), "o");
    }

    #[test]
    fn names_are_trimmed_and_bounded() {
        assert_eq!(clean_name("  Work   and  play ").unwrap(), "Work and play");
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"a".repeat(61)).is_err());
        assert!(clean_name(&"я".repeat(60)).is_ok());
    }

    #[test]
    fn groups_keep_their_order() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("h.db")).unwrap();
        let work = create(&store, "Work").unwrap();
        let free = create(&store, "Freelance").unwrap();
        let home = create(&store, "Home").unwrap();
        assert_eq!(
            list(&store)
                .unwrap()
                .iter()
                .map(|g| g.order)
                .collect::<Vec<_>>(),
            [0, 1, 2]
        );
        reorder(&store, &[home.id.clone(), "nope".into(), work.id.clone()]).unwrap();
        let names: Vec<_> = list(&store).unwrap().into_iter().map(|g| g.name).collect();
        assert_eq!(names, ["Home", "Work", "Freelance"]);
        rename(&store, &free.id, "Side work").unwrap();
        set_collapsed(&store, &free.id, true).unwrap();
        let free = list(&store)
            .unwrap()
            .into_iter()
            .find(|g| g.id == free.id)
            .unwrap();
        assert_eq!((free.name.as_str(), free.collapsed), ("Side work", true));
        assert!(rename(&store, "nope", "x").is_err());
    }
}
