//! Rollback points: the state of each file the agent changes, kept before the change.
//!
//! Every user message is a point. The first time the agent edits a file after a point,
//! the file as it was goes into a content-addressed blob in the data folder (`absent`
//! when it did not exist yet), and after each edit the hash of the result is noted. To
//! roll back to a message, each file changed at or after it gets the state it had at the
//! earliest of those points. A file whose content no longer matches what the agent last
//! wrote was changed by someone else: the user is warned before it is overwritten.
//!
//! Changes made by shell commands are not seen and not rolled back.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use henia_protocol::{FileChange, Message, RewindFile, Role};
use rusqlite::{params, OptionalExtension};
use sha2::{Digest, Sha256};
use similar::TextDiff;

use crate::store::Store;
use crate::{lock, now_ms};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS checkpoints (
    session_id TEXT NOT NULL, point TEXT NOT NULL, path TEXT NOT NULL,
    before TEXT, state TEXT NOT NULL, after TEXT, at INTEGER NOT NULL,
    PRIMARY KEY (session_id, point, path));
";

/// Files larger than this are not kept; they cannot be rolled back.
const MAX_FILE_BYTES: u64 = 5_000_000;
/// All kept file states together, at most. The oldest go first.
const MAX_TOTAL_BYTES: u64 = 1_000_000_000;
/// Points older than this are dropped.
const MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Lines of diff shown per file before rolling back.
const MAX_DIFF_LINES: usize = 80;

const STATE_BLOB: &str = "blob";
const STATE_ABSENT: &str = "absent";
const STATE_LARGE: &str = "large";

fn blobs(data_dir: &Path) -> PathBuf {
    data_dir.join("checkpoints")
}

fn hash(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn err(e: impl std::fmt::Display) -> String {
    format!("Storage error: {e}")
}

/// The path as kept: relative to the project, with forward slashes.
fn relative(project: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(project).ok()?;
    let text = relative.to_string_lossy().replace('\\', "/");
    (!text.is_empty()).then_some(text)
}

/// The kept path inside the project, checked again: `None` when it now leads out of the
/// project through a link, or is a link itself. Nothing is written through links.
fn safe_path(project: &Path, rel: &str) -> Option<PathBuf> {
    let (full, inside) = crate::tools::resolve(project, rel);
    let link = fs::symlink_metadata(&full).is_ok_and(|m| m.file_type().is_symlink());
    (inside && !link).then_some(full)
}

/// The latest user message: the point an edit now belongs to.
pub(crate) fn current_point(messages: &[Message]) -> Option<String> {
    messages
        .iter()
        .rev()
        .find(|m| m.role == Role::User)
        .map(|m| m.id.clone())
}

/// Reads a file for keeping: `None` when absent, `Err(())` when too large to keep.
fn read(path: &Path) -> Option<Result<Vec<u8>, ()>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > MAX_FILE_BYTES {
        return Some(Err(()));
    }
    fs::read(path).ok().map(Ok)
}

fn current_hash(path: &Path) -> Option<String> {
    match read(path)? {
        Ok(bytes) => Some(hash(&bytes)),
        Err(()) => Some(format!(
            "large:{}",
            fs::metadata(path).map_or(0, |m| m.len())
        )),
    }
}

impl Store {
    /// Keeps the state of `path` before the agent changes it, once per point. `known`
    /// is the earlier content when only the agent knows it (it wrote the file itself):
    /// `Some(None)` for a file it created.
    pub(crate) fn checkpoint_before(
        &self,
        data_dir: &Path,
        session_id: &str,
        point: &str,
        project: &Path,
        path: &Path,
        known: Option<Option<&str>>,
    ) -> Result<(), String> {
        let Some(rel) = relative(project, path) else {
            return Ok(());
        };
        let conn = lock(&self.conn);
        let exists: bool = conn
            .query_row(
                "SELECT 1 FROM checkpoints WHERE session_id = ?1 AND point = ?2 AND path = ?3",
                params![session_id, point, rel],
                |_| Ok(true),
            )
            .optional()
            .map_err(err)?
            .unwrap_or(false);
        if exists {
            return Ok(());
        }
        let content = match known {
            Some(text) => text.map(|t| Ok(t.as_bytes().to_vec())),
            None => read(path),
        };
        let (before, state) = match content {
            None => (None, STATE_ABSENT),
            Some(Err(())) => (None, STATE_LARGE),
            Some(Ok(bytes)) => {
                let sha = hash(&bytes);
                let dir = blobs(data_dir);
                fs::create_dir_all(&dir).map_err(err)?;
                let blob = dir.join(&sha);
                // A blob cut short by an earlier interrupted write is written again;
                // the new one appears whole or not at all.
                if !fs::read(&blob).is_ok_and(|kept| hash(&kept) == sha) {
                    let part = dir.join(format!("{sha}.{}.part", uuid::Uuid::new_v4().simple()));
                    fs::write(&part, &bytes).map_err(err)?;
                    if let Err(e) = fs::rename(&part, &blob) {
                        let _ = fs::remove_file(&part);
                        return Err(err(e));
                    }
                }
                (Some(sha), STATE_BLOB)
            }
        };
        conn.execute(
            "INSERT INTO checkpoints (session_id, point, path, before, state, after, at)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6)",
            params![session_id, point, rel, before, state, now_ms() as i64],
        )
        .map_err(err)?;
        Ok(())
    }

    /// Notes what the agent left in `path`, to tell its edits from the user's later on.
    pub(crate) fn checkpoint_after(
        &self,
        session_id: &str,
        point: &str,
        project: &Path,
        path: &Path,
    ) -> Result<(), String> {
        let Some(rel) = relative(project, path) else {
            return Ok(());
        };
        lock(&self.conn)
            .execute(
                "UPDATE checkpoints SET after = ?4, at = ?5
                 WHERE session_id = ?1 AND point = ?2 AND path = ?3",
                params![session_id, point, rel, current_hash(path), now_ms() as i64],
            )
            .map_err(err)?;
        Ok(())
    }

    /// What rolling back to the points in `points` (in conversation order) would change.
    /// Each entry also carries what to write: the blob hash, `None` to delete.
    fn rewind_plan(
        &self,
        data_dir: &Path,
        session_id: &str,
        points: &[String],
        project: &Path,
    ) -> Result<Vec<(RewindFile, Option<String>)>, String> {
        let conn = lock(&self.conn);
        // The earliest point that kept the file decides its target state.
        let mut targets: HashMap<String, (usize, Option<String>, String)> = HashMap::new();
        {
            let mut statement = conn
                .prepare("SELECT point, path, before, state FROM checkpoints WHERE session_id = ?1")
                .map_err(err)?;
            let rows = statement
                .query_map(params![session_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                })
                .map_err(err)?;
            for row in rows {
                let (point, path, before, state) = row.map_err(err)?;
                let Some(order) = points.iter().position(|p| *p == point) else {
                    continue;
                };
                let keep = targets.get(&path).is_none_or(|(o, _, _)| order < *o);
                if keep {
                    targets.insert(path, (order, before, state));
                }
            }
        }
        let mut out = Vec::new();
        let mut paths: Vec<_> = targets.into_iter().collect();
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        for (rel, (_, before, state)) in paths {
            // A folder on the way may have become a link out of the project since.
            let Some(full) = safe_path(project, &rel) else {
                continue;
            };
            // What the agent wrote last, by any point of the session.
            let last_after: Option<Option<String>> = conn
                .query_row(
                    "SELECT after FROM checkpoints WHERE session_id = ?1 AND path = ?2
                     ORDER BY at DESC LIMIT 1",
                    params![session_id, rel],
                    |r| r.get(0),
                )
                .optional()
                .map_err(err)?;
            let now = current_hash(&full);
            let changed_by_hand = last_after.is_some_and(|after| after != now);
            let too_large = state == STATE_LARGE;
            let current = fs::read(&full).ok();
            let target_bytes = match (&before, state.as_str()) {
                (Some(sha), STATE_BLOB) => Some(
                    fs::read(blobs(data_dir).join(sha))
                        .map_err(|e| format!("The kept copy of {rel} is missing: {e}"))?,
                ),
                _ => None,
            };
            if !too_large && current == target_bytes {
                continue;
            }
            let change = match (&current, state.as_str()) {
                (None, _) => FileChange::Added,
                (Some(_), STATE_ABSENT) => FileChange::Deleted,
                _ => FileChange::Modified,
            };
            let old = current
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let new = target_bytes
                .as_deref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let (diff, added, removed) = if too_large {
                (String::new(), 0, 0)
            } else {
                short_diff(&rel, &old, &new)
            };
            out.push((
                RewindFile {
                    path: rel,
                    change,
                    added,
                    removed,
                    diff,
                    changed_by_hand,
                    too_large,
                },
                before.filter(|_| state == STATE_BLOB),
            ));
        }
        Ok(out)
    }

    pub(crate) fn rewind_preview(
        &self,
        data_dir: &Path,
        session_id: &str,
        points: &[String],
        project: &Path,
    ) -> Result<Vec<RewindFile>, String> {
        Ok(self
            .rewind_plan(data_dir, session_id, points, project)?
            .into_iter()
            .map(|(file, _)| file)
            .collect())
    }

    /// Puts the files back as they were at the first of `points`. Refuses when a file was
    /// changed by hand, unless `force`. Returns the paths it changed.
    pub(crate) fn rewind_files(
        &self,
        data_dir: &Path,
        session_id: &str,
        points: &[String],
        project: &Path,
        force: bool,
    ) -> Result<Vec<String>, String> {
        let plan = self.rewind_plan(data_dir, session_id, points, project)?;
        if !force && plan.iter().any(|(f, _)| f.changed_by_hand) {
            return Err(
                "Some files were changed after the agent edited them. Confirm to overwrite them."
                    .into(),
            );
        }
        let mut changed = Vec::new();
        for (file, blob) in plan {
            if file.too_large {
                continue;
            }
            let Some(full) = safe_path(project, &file.path) else {
                continue;
            };
            match blob {
                Some(sha) => {
                    let bytes = fs::read(blobs(data_dir).join(&sha)).map_err(err)?;
                    if let Some(parent) = full.parent() {
                        fs::create_dir_all(parent).map_err(err)?;
                    }
                    fs::write(&full, bytes)
                        .map_err(|e| format!("Cannot write {}: {e}", file.path))?;
                }
                None => {
                    if full.is_file() {
                        fs::remove_file(&full)
                            .map_err(|e| format!("Cannot delete {}: {e}", file.path))?;
                    }
                }
            }
            // The rolled back state now counts as the agent's last write.
            lock(&self.conn)
                .execute(
                    "UPDATE checkpoints SET after = ?3 WHERE rowid = (
                        SELECT rowid FROM checkpoints WHERE session_id = ?1 AND path = ?2
                        ORDER BY at DESC LIMIT 1)",
                    params![session_id, file.path, current_hash(&full)],
                )
                .map_err(err)?;
            changed.push(file.path);
        }
        Ok(changed)
    }

    /// Drops points older than a month and, past the size limit, the oldest ones; then
    /// deletes the kept files nothing refers to.
    pub fn clean_checkpoints(&self, data_dir: &Path) -> Result<(), String> {
        self.clean_checkpoints_with(data_dir, MAX_TOTAL_BYTES, MAX_AGE_MS)
    }

    pub(crate) fn clean_checkpoints_with(
        &self,
        data_dir: &Path,
        max_bytes: u64,
        max_age_ms: u64,
    ) -> Result<(), String> {
        let dir = blobs(data_dir);
        let conn = lock(&self.conn);
        conn.execute(
            "DELETE FROM checkpoints WHERE at < ?1",
            params![now_ms().saturating_sub(max_age_ms) as i64],
        )
        .map_err(err)?;
        // Newest first; once the limit is reached, older points go.
        let rows: Vec<(i64, Option<String>)> = {
            let mut statement = conn
                .prepare("SELECT rowid, before FROM checkpoints ORDER BY at DESC")
                .map_err(err)?;
            let rows = statement
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(err)?;
            rows.filter_map(Result::ok).collect()
        };
        let mut total = 0u64;
        let mut counted = std::collections::HashSet::new();
        for (rowid, before) in rows {
            if let Some(sha) = &before {
                if counted.insert(sha.clone()) {
                    total += fs::metadata(dir.join(sha)).map_or(0, |m| m.len());
                }
            }
            if total > max_bytes {
                conn.execute("DELETE FROM checkpoints WHERE rowid = ?1", params![rowid])
                    .map_err(err)?;
            }
        }
        let used: std::collections::HashSet<String> = {
            let mut statement = conn
                .prepare("SELECT before FROM checkpoints WHERE before IS NOT NULL")
                .map_err(err)?;
            let rows = statement
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(err)?;
            rows.filter_map(Result::ok).collect()
        };
        drop(conn);
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !used.contains(&name) {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
        Ok(())
    }
}

/// A unified diff from the file as it is now to the state it goes back to, cut short.
fn short_diff(path: &str, now: &str, then: &str) -> (String, u32, u32) {
    let diff = TextDiff::from_lines(now, then);
    let (mut added, mut removed) = (0u32, 0u32);
    for change in diff.iter_all_changes() {
        match change.tag() {
            similar::ChangeTag::Insert => added += 1,
            similar::ChangeTag::Delete => removed += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    let text = diff
        .unified_diff()
        .context_radius(2)
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .to_string();
    let mut lines: Vec<&str> = text.lines().collect();
    let cut = lines.len() > MAX_DIFF_LINES;
    lines.truncate(MAX_DIFF_LINES);
    let mut out = lines.join("\n");
    if cut {
        out.push_str("\n…");
    }
    (out, added, removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blob_cut_short_by_an_interrupted_write_is_written_again() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("henia.db")).unwrap();
        let p = project.path();
        let file = p.join("a.txt");
        fs::write(&file, "the whole text\n").unwrap();
        // A write that stopped halfway left the start of the same content.
        fs::create_dir_all(blobs(data.path())).unwrap();
        fs::write(blobs(data.path()).join(hash(b"the whole text\n")), "the wh").unwrap();
        store
            .checkpoint_before(data.path(), "s", "m1", p, &file, None)
            .unwrap();
        fs::write(&file, "changed\n").unwrap();
        store.checkpoint_after("s", "m1", p, &file).unwrap();
        store
            .rewind_files(data.path(), "s", &["m1".to_string()], p, false)
            .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "the whole text\n");
    }

    #[test]
    fn rewinds_to_the_earliest_state_and_notices_hand_edits() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = Store::open(&data.path().join("henia.db")).unwrap();
        let p = project.path();
        let file = p.join("a.txt");
        let created = p.join("dir/new.txt");
        fs::write(&file, "one\n").unwrap();
        let edit = |point: &str, path: &Path, text: &str| {
            store
                .checkpoint_before(data.path(), "s", point, p, path, None)
                .unwrap();
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, text).unwrap();
            store.checkpoint_after("s", point, p, path).unwrap();
        };
        edit("m1", &file, "two\n");
        edit("m2", &file, "three\n");
        edit("m2", &created, "fresh\n");
        let points = vec!["m1".to_string(), "m2".to_string()];

        // Back to m2: a.txt as it was before m2, the new file goes away.
        let preview = store
            .rewind_preview(data.path(), "s", &points[1..], p)
            .unwrap();
        assert_eq!(preview.len(), 2);
        let a = preview.iter().find(|f| f.path == "a.txt").unwrap();
        assert_eq!((a.change, a.added, a.removed), (FileChange::Modified, 1, 1));
        assert!(a.diff.contains("-three") && a.diff.contains("+two"));
        assert!(!a.changed_by_hand);
        let new = preview.iter().find(|f| f.path == "dir/new.txt").unwrap();
        assert_eq!(new.change, FileChange::Deleted);

        // The user changes a.txt: warned, and refused without force.
        fs::write(&file, "mine\n").unwrap();
        let preview = store.rewind_preview(data.path(), "s", &points, p).unwrap();
        assert!(
            preview
                .iter()
                .find(|f| f.path == "a.txt")
                .unwrap()
                .changed_by_hand
        );
        assert!(store
            .rewind_files(data.path(), "s", &points, p, false)
            .is_err());
        let changed = store
            .rewind_files(data.path(), "s", &points, p, true)
            .unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(fs::read_to_string(&file).unwrap(), "one\n");
        assert!(!created.exists());
        assert!(store
            .rewind_preview(data.path(), "s", &points, p)
            .unwrap()
            .is_empty());

        // Cleaning with no room left drops the points and their files.
        store
            .clean_checkpoints_with(data.path(), 0, MAX_AGE_MS)
            .unwrap();
        assert_eq!(fs::read_dir(blobs(data.path())).unwrap().count(), 0);
    }
}
