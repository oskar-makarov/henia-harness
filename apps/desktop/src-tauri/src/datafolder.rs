//! The data folder in Settings: where it is, moving it, and opening a folder moved by
//! hand. The work itself is in `henia_core::relocate`; here are the commands of the window
//! and the restart that switches folders.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use henia_core::data::{DataDir, Source};
use henia_core::relocate::{self, Location, PendingMove};
use serde::Serialize;
use tauri::{AppHandle, Manager};

/// What the start found about the data folder, kept for the window.
pub struct Opened {
    pub data: DataDir,
    pub source: Source,
    /// No database there when Henia started: a first start, or data moved away by hand.
    pub fresh: bool,
    /// A move asked for earlier that failed at this start, and why.
    pub move_error: Mutex<Option<String>>,
}

#[derive(Serialize)]
pub struct FolderInfo {
    path: String,
    /// `env`, `exe`, `chosen` or `system`.
    source: Source,
    portable: bool,
    fresh: bool,
    /// The system's folder, where Henia looks when nothing else is chosen.
    system_path: Option<String>,
    move_error: Option<String>,
}

#[tauri::command]
pub fn data_folder(opened: tauri::State<'_, Opened>) -> FolderInfo {
    FolderInfo {
        path: opened.data.path.display().to_string(),
        source: opened.source,
        portable: opened.data.portable,
        fresh: opened.fresh,
        system_path: DataDir::system().map(|d| d.path.display().to_string()),
        move_error: opened.move_error.lock().ok().and_then(|mut e| e.take()),
    }
}

/// What a move or an opening would do, or why it cannot. `problem` is a code the window
/// words: same, nested, not_empty, no_space, not_absolute, not_henia, missing, busy,
/// portable, unreadable, no_settings.
#[derive(Serialize, Default)]
pub struct Check {
    problem: Option<&'static str>,
    detail: Option<String>,
    files: u64,
    bytes: u64,
    free: Option<u64>,
}

fn problem(p: relocate::Problem) -> Check {
    Check {
        problem: Some(p.code),
        detail: Some(p.detail),
        ..Default::default()
    }
}

/// Moves and choices only apply where nothing overrides them: not in a portable setup.
fn movable(opened: &Opened) -> Result<PathBuf, Check> {
    if opened.data.portable {
        return Err(Check {
            problem: Some("portable"),
            ..Default::default()
        });
    }
    relocate::location_file().ok_or(Check {
        problem: Some("no_settings"),
        ..Default::default()
    })
}

#[tauri::command]
pub async fn data_check_move(opened: tauri::State<'_, Opened>, to: String) -> Result<Check, ()> {
    if let Err(check) = movable(&opened) {
        return Ok(check);
    }
    let from = opened.data.path.clone();
    let to = PathBuf::from(to);
    // Counting a large folder takes a while: off the window's thread.
    Ok(tauri::async_runtime::spawn_blocking(move || {
        match relocate::check_move(&from, &to, relocate::free_space(&to)) {
            Ok(check) => Check {
                files: check.need.files,
                bytes: check.need.bytes,
                free: check.free,
                ..Default::default()
            },
            Err(p) => problem(p),
        }
    })
    .await
    .unwrap_or_default())
}

#[tauri::command]
pub fn data_check_attach(opened: tauri::State<'_, Opened>, folder: String) -> Check {
    if opened.source == Source::Env || opened.source == Source::Exe {
        return Check {
            problem: Some("portable"),
            ..Default::default()
        };
    }
    let folder = PathBuf::from(folder);
    if let Err(p) = relocate::check_attach(&opened.data.path, &folder) {
        return problem(p);
    }
    if crate::tray::in_use(&folder) {
        return Check {
            problem: Some("busy"),
            ..Default::default()
        };
    }
    Check::default()
}

/// Asks for the move and restarts: the copy runs at the start, before the database opens.
#[tauri::command]
pub fn data_move(
    app: AppHandle,
    opened: tauri::State<'_, Opened>,
    to: String,
) -> Result<(), String> {
    let file = movable(&opened).map_err(|c| c.problem.unwrap_or_default().to_string())?;
    let to = PathBuf::from(to);
    relocate::check_move(&opened.data.path, &to, relocate::free_space(&to))
        .map_err(|p| p.to_string())?;
    let mut location = relocate::read_location(&file);
    location.pending_move = Some(PendingMove {
        from: opened.data.path.clone(),
        to,
    });
    relocate::write_location(&file, &location)?;
    restart(app, &opened.data.path);
    Ok(())
}

/// Makes a folder moved by hand the data folder, and restarts on it. Nothing is copied.
#[tauri::command]
pub fn data_attach(
    app: AppHandle,
    opened: tauri::State<'_, Opened>,
    folder: String,
) -> Result<(), String> {
    if opened.source == Source::Env || opened.source == Source::Exe {
        return Err("portable".into());
    }
    let file = relocate::location_file().ok_or("no_settings")?;
    let folder = PathBuf::from(folder);
    relocate::check_attach(&opened.data.path, &folder).map_err(|p| p.to_string())?;
    if crate::tray::in_use(&folder) {
        return Err("busy".into());
    }
    relocate::write_location(
        &file,
        &Location {
            path: Some(folder),
            pending_move: None,
        },
    )?;
    restart(app, &opened.data.path);
    Ok(())
}

/// Ends everything Henia started, lets the folder go and starts again.
fn restart(app: AppHandle, data: &Path) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    let port = data.join("instance.port");
    std::thread::spawn(move || {
        henia_core::process::stop_all();
        app.state::<crate::pty::Terminals>().close_all();
        // The next start must not find this one still holding the folder.
        let _ = std::fs::remove_file(port);
        app.restart();
    });
}

/// At start: a move asked for from this folder is done now, before anything opens the
/// database. `progress` gets the bytes copied and the total. Returns the folder to use, and
/// why a move failed. On success the app restarts on the new folder at once.
pub fn finish_move(
    data: &DataDir,
    progress: &mut dyn FnMut(u64, u64) -> Result<(), String>,
) -> Option<Result<PathBuf, String>> {
    if data.portable {
        return None;
    }
    let file = relocate::location_file()?;
    relocate::finish_move(&file, &data.path, progress)
}
