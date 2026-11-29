//! The file explorer of the side panel: one folder of the project at a time, Git's view of
//! what changed and what is ignored, a file's text for the viewer, and showing a file in
//! the system's file manager. Nothing outside the project folder is ever read.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde::Serialize;

/// Files larger than this are not shown in the viewer.
const MAX_VIEW: u64 = 1024 * 1024;

#[derive(Serialize, Debug, PartialEq)]
pub struct Entry {
    name: String,
    /// From the project folder, with `/`.
    path: String,
    dir: bool,
    /// Starts with a dot.
    hidden: bool,
}

#[derive(Serialize)]
pub struct FileText {
    /// `None` for a binary file or one too large to show.
    text: Option<String>,
    size: u64,
}

/// The project folder as the system knows it, and `rel` inside it. Refuses anything that
/// leaves the folder, by `..`, an absolute path or a link.
pub fn inside(root: &str, rel: &str) -> Result<(PathBuf, PathBuf), String> {
    let root = Path::new(root)
        .canonicalize()
        .map_err(|_| "The project folder does not exist.".to_string())?;
    let rel = Path::new(rel);
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err("The path leaves the project folder.".into());
    }
    let full = root.join(rel);
    let real = full
        .canonicalize()
        .map_err(|_| "The file does not exist.".to_string())?;
    if !real.starts_with(&root) {
        return Err("The path leaves the project folder.".into());
    }
    Ok((root, real))
}

fn rel_of(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// One folder: folders first, then files, by name. `.git` is never listed.
#[tauri::command]
pub fn fs_list(root: String, dir: String) -> Result<Vec<Entry>, String> {
    let (root, path) = inside(&root, &dir)?;
    let mut out: Vec<Entry> = std::fs::read_dir(&path)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if name == ".git" {
                return None;
            }
            let dir = e.file_type().ok()?.is_dir();
            Some(Entry {
                path: rel_of(&root, &e.path()),
                hidden: name.starts_with('.'),
                name,
                dir,
            })
        })
        .collect();
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

/// Git's status by path: `M` changed, `A` added, `?` new, `D` deleted, `R` renamed, `!`
/// ignored (a folder ends with `/`). Empty outside a repository or without Git.
#[tauri::command]
pub fn fs_git(root: String) -> BTreeMap<String, String> {
    let Ok((root, _)) = inside(&root, "") else {
        return BTreeMap::new();
    };
    let mut cmd = Command::new("git");
    // A repository's own config must not start programs here: no fsmonitor hook, no
    // index refresh that writes, no pager.
    cmd.args([
        "-c",
        "core.fsmonitor=false",
        "-c",
        "core.untrackedCache=false",
        "--no-optional-locks",
        "--no-pager",
    ]);
    cmd.arg("-C").arg(plain(&root)).args([
        "status",
        "--porcelain=v1",
        "-z",
        "--ignored=matching",
        "--untracked-files=all",
    ]);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let prefix = git_prefix(&root);
    match cmd.output() {
        Ok(o) if o.status.success() => {
            under(parse_status(&String::from_utf8_lossy(&o.stdout)), &prefix)
        }
        _ => BTreeMap::new(),
    }
}

/// Where the project folder sits in its repository, as `sub/dir/`; empty at the top.
fn git_prefix(root: &Path) -> String {
    let mut cmd = Command::new("git");
    cmd.args(["-c", "core.fsmonitor=false", "--no-optional-locks"])
        .arg("-C")
        .arg(plain(root))
        .args(["rev-parse", "--show-prefix"]);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Git names paths from the top of the repository: keeps those inside the project
/// folder, named from there.
pub fn under(map: BTreeMap<String, String>, prefix: &str) -> BTreeMap<String, String> {
    if prefix.is_empty() {
        return map;
    }
    map.into_iter()
        .filter_map(|(p, m)| {
            p.strip_prefix(prefix)
                .filter(|r| !r.is_empty())
                .map(|r| (r.to_string(), m))
        })
        .collect()
}

/// `git status --porcelain=v1 -z` into path and one letter.
pub fn parse_status(out: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut parts = out.split('\0').filter(|p| !p.is_empty());
    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let (xy, path) = entry.split_at(3);
        let xy = xy.trim_end();
        let letter = match xy {
            "!!" => "!",
            "??" => "?",
            x if x.contains('R') => {
                // A rename names the old path next; it is gone.
                parts.next();
                "R"
            }
            x if x.contains('A') => "A",
            x if x.contains('D') => "D",
            _ => "M",
        };
        map.insert(path.to_string(), letter.to_string());
    }
    map
}

#[tauri::command]
pub fn fs_read(root: String, path: String) -> Result<FileText, String> {
    let (_, full) = inside(&root, &path)?;
    let meta = std::fs::metadata(&full).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err("This is not a file.".into());
    }
    if meta.len() > MAX_VIEW {
        return Ok(FileText {
            text: None,
            size: meta.len(),
        });
    }
    let bytes = std::fs::read(&full).map_err(|e| e.to_string())?;
    let text = (!bytes.contains(&0))
        .then(|| String::from_utf8(bytes).ok())
        .flatten();
    Ok(FileText {
        text,
        size: meta.len(),
    })
}

/// A path other programs understand: Windows' verbatim `\\?\C:\x` becomes `C:\x`.
pub fn plain(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Shows the file or folder in Explorer, Finder or the file manager.
#[tauri::command]
pub fn fs_reveal(root: String, path: String) -> Result<(), String> {
    let (_, full) = inside(&root, &path)?;
    let full = plain(&full);
    #[cfg(target_os = "windows")]
    let result = {
        let mut arg = std::ffi::OsString::from("/select,");
        arg.push(&full);
        henia_core::process::spawn_detached(Command::new("explorer").arg(arg), 0)
    };
    #[cfg(target_os = "macos")]
    let result = henia_core::process::spawn_detached(Command::new("open").arg("-R").arg(&full), 0);
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = henia_core::process::spawn_detached(
        Command::new("xdg-open").arg(if full.is_dir() {
            full.clone()
        } else {
            full.parent().map(Path::to_path_buf).unwrap_or(full.clone())
        }),
        0,
    );
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project() -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("henia-explorer-{:x}", crate::tray::rand_token()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        std::fs::write(dir.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(dir.join(".env"), "KEY=1").unwrap();
        std::fs::write(dir.join("README.md"), "hi").unwrap();
        std::fs::write(dir.join("blob.bin"), [0u8, 1, 2]).unwrap();
        dir
    }

    #[test]
    fn lists_folders_first_and_never_the_git_folder() {
        let dir = project();
        let root = dir.to_string_lossy().to_string();
        let names: Vec<_> = fs_list(root.clone(), String::new())
            .unwrap()
            .into_iter()
            .map(|e| (e.name, e.dir, e.hidden))
            .collect();
        assert_eq!(names[0], ("src".into(), true, false));
        assert!(names.contains(&(".env".into(), false, true)));
        assert!(!names.iter().any(|n| n.0 == ".git"));
        assert_eq!(fs_list(root, "src".into()).unwrap()[0].path, "src/main.rs");
    }

    #[test]
    fn never_reads_outside_the_project() {
        let dir = project();
        let root = dir.to_string_lossy().to_string();
        assert!(fs_read(root.clone(), "../secret".into()).is_err());
        assert!(fs_read(root.clone(), "C:/Windows/win.ini".into()).is_err());
        assert!(fs_read(root.clone(), "/etc/passwd".into()).is_err());
        assert!(fs_list(root.clone(), "src/../..".into()).is_err());
        assert_eq!(
            fs_read(root.clone(), "src/main.rs".into())
                .unwrap()
                .text
                .as_deref(),
            Some("fn main() {}")
        );
        assert!(fs_read(root, "blob.bin".into()).unwrap().text.is_none());
    }

    #[test]
    fn paths_lose_the_verbatim_prefix() {
        assert_eq!(
            plain(Path::new(r"\\?\H:\proj\a.rs")),
            PathBuf::from(r"H:\proj\a.rs")
        );
        assert_eq!(
            plain(Path::new(r"\\?\UNC\srv\share\a")),
            PathBuf::from(r"\\srv\share\a")
        );
        assert_eq!(plain(Path::new("/home/me/a")), PathBuf::from("/home/me/a"));
    }

    #[test]
    fn marks_of_a_project_inside_a_bigger_repository_are_its_own() {
        let m = parse_status(
            " M apps/web/src/a.ts\0?? apps/web/new.ts\0 M other/b.ts\0!! apps/web/dist/\0",
        );
        let m = under(m, "apps/web/");
        assert_eq!(m["src/a.ts"], "M");
        assert_eq!(m["new.ts"], "?");
        assert_eq!(m["dist/"], "!");
        assert!(!m.keys().any(|k| k.contains("other")));
    }

    #[test]
    fn reads_git_status_letters() {
        let out =
            " M src/a.rs\0A  src/b.rs\0?? new.txt\0!! target/\0R  new.rs\0old.rs\0 D gone.rs\0";
        let m = parse_status(out);
        assert_eq!(m["src/a.rs"], "M");
        assert_eq!(m["src/b.rs"], "A");
        assert_eq!(m["new.txt"], "?");
        assert_eq!(m["target/"], "!");
        assert_eq!(m["new.rs"], "R");
        assert_eq!(m["gone.rs"], "D");
        assert!(!m.contains_key("old.rs"));
    }
}
