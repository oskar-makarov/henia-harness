//! Data folders of tests, removed once the test process has ended.
//!
//! An open app keeps its database open until the process ends: sessions and the shared
//! state hold each other, so dropping the app does not close it. On Windows an open file
//! cannot be deleted, so a test's temporary data folder outlived its `TempDir` and every
//! run left thousands of `.tmp*` folders with a `henia.db` in the temp folder. A data
//! folder a test made there (a debug build, inside a `.tmp` folder right in the temp
//! folder) is noted when the app opens on it, in a list next to it; a small helper started
//! with the first one waits for the process to end and removes what is left. Elsewhere
//! nothing happens: open files can be deleted there, and `TempDir` already removes them.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The list of this process, once the helper runs.
static LIST: Mutex<Option<PathBuf>> = Mutex::new(None);

/// The test's temporary folder `data` is in: `<temp>/.tmpXXXX` or a folder inside it, in a
/// debug build on Windows.
fn test_folder(data: &Path) -> Option<PathBuf> {
    if !cfg!(all(windows, debug_assertions)) {
        return None;
    }
    let temp = std::env::temp_dir();
    data.ancestors()
        .find(|a| {
            a.parent() == Some(temp.as_path())
                && a.file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with(".tmp"))
        })
        .map(Path::to_path_buf)
}

/// Notes a data folder an app opened on, see the module comment.
pub(crate) fn note(data: &Path) {
    let Some(folder) = test_folder(data) else {
        return;
    };
    let mut slot = LIST.lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let list = std::env::temp_dir().join(format!("henia-leftovers-{}.txt", std::process::id()));
        if std::fs::write(&list, "").is_err() || start_helper(&list).is_err() {
            let _ = std::fs::remove_file(&list);
            return;
        }
        *slot = Some(list);
    }
    let Some(list) = slot.as_ref() else {
        return;
    };
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(list) {
        let _ = writeln!(file, "{}", folder.display());
    }
}

/// Waits for this process to end, then removes the folders in the list and the list. A
/// folder Windows still holds for a moment (files of the ended process being closed) is
/// tried again for up to ten seconds.
fn start_helper(list: &Path) -> std::io::Result<()> {
    let script = format!(
        "Wait-Process -Id {} -ErrorAction SilentlyContinue; \
         Get-Content -LiteralPath '{list}' | Sort-Object -Unique | ForEach-Object {{ \
         for ($i = 0; $i -lt 40 -and (Test-Path -LiteralPath $_); $i++) {{ \
         Remove-Item -LiteralPath $_ -Recurse -Force -ErrorAction SilentlyContinue; \
         if (Test-Path -LiteralPath $_) {{ Start-Sleep -Milliseconds 250 }} }} }}; \
         Remove-Item -LiteralPath '{list}' -Force -ErrorAction SilentlyContinue",
        std::process::id(),
        list = list.display()
    );
    let mut command = std::process::Command::new("powershell");
    crate::process::hide_window_std(&mut command);
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // CREATE_NO_WINDOW: no console flashes up next to the tests.
    crate::process::spawn_detached(&mut command, 0x0800_0000).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_temporary_folder_of_a_debug_build_is_noted() {
        let temp = std::env::temp_dir();
        let made = cfg!(all(windows, debug_assertions)).then(|| temp.join(".tmpAbC123"));
        assert_eq!(test_folder(&temp.join(".tmpAbC123")), made);
        assert_eq!(test_folder(&temp.join(".tmpAbC123").join("data")), made);
        assert_eq!(test_folder(&temp.join("Henia")), None);
        assert_eq!(test_folder(Path::new("D:/Henia")), None);
    }
}
