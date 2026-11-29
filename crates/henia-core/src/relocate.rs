//! Moving the data folder, or opening one moved by hand.
//!
//! The folder the user chose is kept outside every data folder, in the app's own place in
//! the system's settings folder (`location_file`), so it survives the move and a folder
//! deleted by hand. A chosen folder is not portable: API keys stay in the system keyring.
//!
//! A move copies everything while nothing uses the data: it is asked for while Henia runs
//! (`Location::pending_move`) and done at the next start, before the database opens. The
//! copy is checked file by file and the database is opened and checked; only then does the
//! chosen folder change. On any failure the new folder goes again and the old one stays in
//! use. The old folder is never deleted.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Never copied: it names the running app of the old folder, and a start on the new
/// folder that found it would ask that app to show itself and end.
const NOT_COPIED: &[&str] = &["instance.port"];
/// The app's identifier: its own folder in the system's settings folder.
const APP_ID: &str = "app.henia.desktop";

/// What `location_file` holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    /// The data folder the user chose; none: the system's folder.
    #[serde(default)]
    pub path: Option<PathBuf>,
    /// A move asked for, done at the next start.
    #[serde(default)]
    pub pending_move: Option<PendingMove>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingMove {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// `<settings folder>/app.henia.desktop/data-location.json`: never inside a data folder.
pub fn location_file() -> Option<PathBuf> {
    dirs::config_local_dir().map(|d| d.join(APP_ID).join("data-location.json"))
}

pub fn read_location(file: &Path) -> Location {
    fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Written beside and renamed over, so a crash leaves the old choice whole.
pub fn write_location(file: &Path, location: &Location) -> Result<(), String> {
    if let Some(parent) = file.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {e}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(location).map_err(|e| e.to_string())?;
    let temp = file.with_extension("json.tmp");
    fs::write(&temp, text).map_err(|e| format!("Cannot save {}: {e}", file.display()))?;
    fs::rename(&temp, file).map_err(|e| {
        let _ = fs::remove_file(&temp);
        format!("Cannot save {}: {e}", file.display())
    })
}

/// Why a folder cannot be used. `code` is for the UI to word; `detail` for the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub code: &'static str,
    pub detail: String,
}

impl Problem {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

/// The real place of a path that may not exist yet: its nearest existing folder resolved
/// (links and junctions followed), the rest appended. Two names of one folder compare equal.
pub fn real(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut rest = Vec::new();
    let mut at = absolute.as_path();
    loop {
        if let Ok(found) = fs::canonicalize(at) {
            let mut out = strip_verbatim(found);
            for part in rest.iter().rev() {
                out.push(part);
            }
            return out;
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                at = parent;
            }
            _ => return absolute,
        }
    }
}

/// `\\?\C:\x` as `C:\x`, so that it compares with paths that never had the prefix.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let mut components = path.components();
    match components.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            std::path::Prefix::VerbatimDisk(letter) => {
                let mut out = PathBuf::from(format!("{}:\\", letter as char));
                out.extend(components.filter(|c| !matches!(c, Component::RootDir)));
                out
            }
            _ => path,
        },
        _ => path,
    }
}

fn same_or_nested(a: &Path, b: &Path) -> Option<&'static str> {
    let (a, b) = (real(a), real(b));
    if a == b {
        Some("same")
    } else if b.starts_with(&a) || a.starts_with(&b) {
        Some("nested")
    } else {
        None
    }
}

/// Files and bytes in a folder, links not followed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub files: u64,
    pub bytes: u64,
}

fn is_link(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    false
}

fn tally(folder: &Path, top: bool, into: &mut Tally) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if top && NOT_COPIED.iter().any(|n| name == *n) {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(entry.path()) else {
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        if meta.is_dir() {
            tally(&entry.path(), false, into);
        } else {
            into.files += 1;
            into.bytes += meta.len();
        }
    }
}

/// Free room on the drive holding `path`, when the system says.
pub fn free_space(path: &Path) -> Option<u64> {
    let target = real(path);
    let disks = sysinfo::Disks::new_with_refreshed_list().ok()?;
    disks
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| d.available_space())
}

/// Whether `folder` holds Henia's data: a database Henia made.
pub fn check_data(folder: &Path) -> Result<(), Problem> {
    let db = folder.join("henia.db");
    if !folder.is_dir() {
        return Err(Problem::new("missing", folder.display().to_string()));
    }
    if !db.is_file() {
        return Err(Problem::new("not_henia", "no henia.db"));
    }
    let open = rusqlite::Connection::open_with_flags(
        &db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| Problem::new("not_henia", e.to_string()))?;
    let tables: Vec<String> = open
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .and_then(|mut s| {
            s.query_map([], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|e| Problem::new("not_henia", e.to_string()))?;
    for needed in ["sessions", "settings", "messages"] {
        if !tables.iter().any(|t| t == needed) {
            return Err(Problem::new("not_henia", format!("no table {needed}")));
        }
    }
    Ok(())
}

/// What a move needs, checked before it is asked for and again before it starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct MoveCheck {
    pub need: Tally,
    /// Free room where the data goes, when known.
    pub free: Option<u64>,
}

/// A move from `from` to `to`: not the same folder or one inside the other, a new or empty
/// target, and room for everything with a margin. `free`: the room there, measured by the
/// caller (`free_space`).
pub fn check_move(from: &Path, to: &Path, free: Option<u64>) -> Result<MoveCheck, Problem> {
    if !to.is_absolute() {
        return Err(Problem::new("not_absolute", to.display().to_string()));
    }
    if let Some(code) = same_or_nested(from, to) {
        return Err(Problem::new(code, to.display().to_string()));
    }
    if to.exists() {
        let empty = fs::read_dir(to)
            .map_err(|e| Problem::new("unreadable", e.to_string()))?
            .next()
            .is_none();
        if !empty {
            return Err(Problem::new("not_empty", to.display().to_string()));
        }
    }
    let mut need = Tally::default();
    tally(from, true, &mut need);
    // A margin for the database growing and the file system's own bookkeeping.
    let margin = (need.bytes / 50).max(64 << 20);
    if let Some(free) = free {
        if free < need.bytes + margin {
            return Err(Problem::new(
                "no_space",
                format!("{} bytes needed, {free} free", need.bytes + margin),
            ));
        }
    }
    Ok(MoveCheck { need, free })
}

/// Opening a folder moved by hand: Henia's data, and not the folder in use.
pub fn check_attach(current: &Path, folder: &Path) -> Result<(), Problem> {
    if !folder.is_absolute() {
        return Err(Problem::new("not_absolute", folder.display().to_string()));
    }
    if real(current) == real(folder) {
        return Err(Problem::new("same", folder.display().to_string()));
    }
    check_data(folder)
}

/// Copies the data folder, then checks the copy: the same files with the same sizes, and a
/// database that opens and passes SQLite's own check. On failure everything this made in
/// `to` is removed again. `progress` gets the bytes done and the total, and may stop the
/// copy by returning an error.
pub fn copy_data(
    from: &Path,
    to: &Path,
    free: Option<u64>,
    progress: &mut dyn FnMut(u64, u64) -> Result<(), String>,
) -> Result<Tally, String> {
    let check = check_move(from, to, free).map_err(|p| p.to_string())?;
    let created = !to.exists();
    let result = (|| {
        fs::create_dir_all(to).map_err(|e| format!("Cannot create {}: {e}", to.display()))?;
        let mut copied = BTreeMap::new();
        let mut done = 0;
        copy_tree(
            from,
            to,
            Path::new(""),
            &mut copied,
            &mut done,
            check.need.bytes,
            progress,
        )?;
        verify(to, &copied)?;
        check_copied_database(to)?;
        Ok(Tally {
            files: copied.len() as u64,
            bytes: done,
        })
    })();
    if result.is_err() {
        if created {
            let _ = fs::remove_dir_all(to);
        } else if let Ok(entries) = fs::read_dir(to) {
            // It was empty before: whatever is in it now is this copy's.
            for entry in entries.flatten() {
                let path = entry.path();
                let _ = if path.is_dir() {
                    fs::remove_dir_all(&path)
                } else {
                    fs::remove_file(&path)
                };
            }
        }
    }
    result
}

fn copy_tree(
    from: &Path,
    to: &Path,
    rel: &Path,
    copied: &mut BTreeMap<PathBuf, u64>,
    done: &mut u64,
    total: u64,
    progress: &mut dyn FnMut(u64, u64) -> Result<(), String>,
) -> Result<(), String> {
    let folder = from.join(rel);
    let entries =
        fs::read_dir(&folder).map_err(|e| format!("Cannot read {}: {e}", folder.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("Cannot read {}: {e}", folder.display()))?;
        let name = entry.file_name();
        if rel.as_os_str().is_empty() && NOT_COPIED.iter().any(|n| name == *n) {
            continue;
        }
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
        // Links are not followed: what they point at is not part of the data.
        if is_link(&meta) {
            continue;
        }
        let rel = rel.join(&name);
        if meta.is_dir() {
            fs::create_dir_all(to.join(&rel))
                .map_err(|e| format!("Cannot create {}: {e}", to.join(&rel).display()))?;
            copy_tree(from, to, &rel, copied, done, total, progress)?;
        } else {
            let bytes = fs::copy(&path, to.join(&rel))
                .map_err(|e| format!("Cannot copy {}: {e}", path.display()))?;
            copied.insert(rel, bytes);
            *done += bytes;
            progress(*done, total)?;
        }
    }
    Ok(())
}

/// Every file copied is there with the size copied, and nothing else is.
fn verify(to: &Path, copied: &BTreeMap<PathBuf, u64>) -> Result<(), String> {
    let mut found = BTreeMap::new();
    fn walk(root: &Path, rel: &Path, found: &mut BTreeMap<PathBuf, u64>) -> Result<(), String> {
        let folder = root.join(rel);
        for entry in fs::read_dir(&folder).map_err(|e| e.to_string())?.flatten() {
            let meta = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            let rel = rel.join(entry.file_name());
            if meta.is_dir() {
                walk(root, &rel, found)?;
            } else {
                found.insert(rel, meta.len());
            }
        }
        Ok(())
    }
    walk(to, Path::new(""), &mut found)?;
    if &found != copied {
        let wrong = copied
            .iter()
            .find(|(path, size)| found.get(*path) != Some(size))
            .map(|(path, _)| path.display().to_string())
            .unwrap_or_default();
        return Err(format!(
            "The copy is not complete: {} files expected, {} found ({wrong}).",
            copied.len(),
            found.len()
        ));
    }
    Ok(())
}

fn check_copied_database(to: &Path) -> Result<(), String> {
    if !to.join("henia.db").exists() {
        return Ok(());
    }
    check_data(to).map_err(|p| format!("The copied database does not open: {p}"))?;
    let db = rusqlite::Connection::open(to.join("henia.db")).map_err(|e| e.to_string())?;
    let answer: String = db
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if answer != "ok" {
        return Err(format!("The copied database is damaged: {answer}"));
    }
    Ok(())
}

/// The move asked for in `file`, if it is from `current`: copies, then makes `to` the
/// chosen folder. On failure the choice stays as it was. Either way the request is gone, so
/// a failing move is not tried at every start. Returns the new folder.
pub fn finish_move(
    file: &Path,
    current: &Path,
    progress: &mut dyn FnMut(u64, u64) -> Result<(), String>,
) -> Option<Result<PathBuf, String>> {
    let mut location = read_location(file);
    let pending = location.pending_move.take()?;
    if real(&pending.from) != real(current) {
        let _ = write_location(file, &location);
        return None;
    }
    let result = copy_data(
        &pending.from,
        &pending.to,
        free_space(&pending.to),
        progress,
    );
    if result.is_ok() {
        location.path = Some(pending.to.clone());
    }
    if let Err(error) = write_location(file, &location) {
        return Some(Err(error));
    }
    Some(result.map(|_| pending.to))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A data folder as Henia leaves it: a database, copies, attachments.
    fn data_folder(root: &Path) {
        let db = rusqlite::Connection::open(root.join("henia.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE sessions (id TEXT); CREATE TABLE settings (key TEXT, value TEXT);
             CREATE TABLE messages (id TEXT); INSERT INTO sessions VALUES ('s1');",
        )
        .unwrap();
        drop(db);
        fs::create_dir_all(root.join("workspaces/c1/src")).unwrap();
        fs::write(root.join("workspaces/c1/src/main.rs"), "fn main() {}").unwrap();
        fs::create_dir_all(root.join("attachments")).unwrap();
        fs::write(root.join("attachments/a.png"), vec![7u8; 4096]).unwrap();
        fs::write(root.join("instance.port"), "1234 token").unwrap();
    }

    fn no_progress() -> impl FnMut(u64, u64) -> Result<(), String> {
        |_, _| Ok(())
    }

    #[test]
    fn a_move_copies_everything_and_checks_it() {
        let from = tempfile::tempdir().unwrap();
        let place = tempfile::tempdir().unwrap();
        data_folder(from.path());
        let to = place.path().join("Henia");
        let copied = copy_data(from.path(), &to, Some(u64::MAX), &mut no_progress()).unwrap();
        assert_eq!(copied.files, 3);
        assert_eq!(
            fs::read_to_string(to.join("workspaces/c1/src/main.rs")).unwrap(),
            "fn main() {}"
        );
        assert!(!to.join("instance.port").exists());
        check_data(&to).unwrap();
        // The old folder stays as it was.
        assert!(from.path().join("henia.db").is_file());
        assert!(from.path().join("instance.port").is_file());
    }

    #[test]
    fn a_failed_move_leaves_nothing_behind() {
        let from = tempfile::tempdir().unwrap();
        let place = tempfile::tempdir().unwrap();
        data_folder(from.path());
        let to = place.path().join("Henia");
        let mut files = 0;
        let mut fail_midway = |_, _| {
            files += 1;
            if files == 2 {
                Err("the drive went away".to_string())
            } else {
                Ok(())
            }
        };
        let error = copy_data(from.path(), &to, None, &mut fail_midway).unwrap_err();
        assert!(error.contains("went away"));
        assert!(!to.exists());

        // An empty folder the user chose stays, empty.
        fs::create_dir(&to).unwrap();
        let mut fail = |_, _| Err("stop".to_string());
        copy_data(from.path(), &to, None, &mut fail).unwrap_err();
        assert!(to.is_dir());
        assert_eq!(fs::read_dir(&to).unwrap().count(), 0);
    }

    #[test]
    fn a_move_needs_room_and_an_empty_folder_elsewhere() {
        let from = tempfile::tempdir().unwrap();
        let place = tempfile::tempdir().unwrap();
        data_folder(from.path());
        let to = place.path().join("Henia");
        assert_eq!(
            check_move(from.path(), &to, Some(1000)).unwrap_err().code,
            "no_space"
        );
        assert!(!to.exists());
        let check = check_move(from.path(), &to, Some(1 << 30)).unwrap();
        assert_eq!(check.need.files, 3);
        assert_eq!(
            check_move(from.path(), from.path(), None).unwrap_err().code,
            "same"
        );
        assert_eq!(
            check_move(from.path(), &from.path().join("inner"), None)
                .unwrap_err()
                .code,
            "nested"
        );
        fs::create_dir(&to).unwrap();
        fs::write(to.join("x.txt"), "user file").unwrap();
        assert_eq!(
            check_move(from.path(), &to, None).unwrap_err().code,
            "not_empty"
        );
        assert_eq!(
            check_move(from.path(), Path::new("relative"), None)
                .unwrap_err()
                .code,
            "not_absolute"
        );
    }

    #[test]
    fn only_a_folder_with_henia_data_is_opened() {
        let current = tempfile::tempdir().unwrap();
        let moved = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        data_folder(moved.path());
        check_attach(current.path(), moved.path()).unwrap();
        fs::write(
            other.path().join("henia.db"),
            "not a database at all, just text",
        )
        .unwrap();
        assert_eq!(
            check_attach(current.path(), other.path()).unwrap_err().code,
            "not_henia"
        );
        let empty = tempfile::tempdir().unwrap();
        assert_eq!(
            check_attach(current.path(), empty.path()).unwrap_err().code,
            "not_henia"
        );
        assert_eq!(
            check_attach(moved.path(), moved.path()).unwrap_err().code,
            "same"
        );
        assert_eq!(
            check_attach(current.path(), &current.path().join("gone"))
                .unwrap_err()
                .code,
            "missing"
        );
    }

    #[test]
    fn the_move_is_done_once_and_the_choice_follows_it() {
        let settings = tempfile::tempdir().unwrap();
        let from = tempfile::tempdir().unwrap();
        let place = tempfile::tempdir().unwrap();
        data_folder(from.path());
        let file = settings.path().join(APP_ID).join("data-location.json");
        let to = place.path().join("Henia");
        assert!(finish_move(&file, from.path(), &mut no_progress()).is_none());
        write_location(
            &file,
            &Location {
                path: None,
                pending_move: Some(PendingMove {
                    from: from.path().to_path_buf(),
                    to: to.clone(),
                }),
            },
        )
        .unwrap();
        let moved = finish_move(&file, from.path(), &mut no_progress())
            .unwrap()
            .unwrap();
        assert_eq!(moved, to);
        assert_eq!(
            read_location(&file),
            Location {
                path: Some(to.clone()),
                pending_move: None
            }
        );
        // A failed move keeps the choice and is not tried again.
        let again = place.path().join("Again");
        fs::create_dir(&again).unwrap();
        fs::write(again.join("x"), "taken").unwrap();
        write_location(
            &file,
            &Location {
                path: Some(to.clone()),
                pending_move: Some(PendingMove {
                    from: to.clone(),
                    to: again.clone(),
                }),
            },
        )
        .unwrap();
        assert!(finish_move(&file, &to, &mut no_progress())
            .unwrap()
            .is_err());
        assert_eq!(
            read_location(&file),
            Location {
                path: Some(to),
                pending_move: None
            }
        );
        assert_eq!(fs::read_to_string(again.join("x")).unwrap(), "taken");
    }

    #[test]
    fn one_folder_under_two_names_is_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        fs::create_dir(&a).unwrap();
        assert_eq!(real(&a.join("..").join("a")), real(&a));
        assert_eq!(real(&a.join("new")), real(&a).join("new"));
    }
}
