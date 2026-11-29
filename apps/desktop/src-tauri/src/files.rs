//! Files the user asked for: an exported session or an artifact saved where the user picks
//! in the system dialog, and a page opened in the default browser from a temporary file.
//! The window never names a path to write: the dialog does, or the temp folder.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;

/// Text files only, and not large: an export or an artifact.
const MAX_BYTES: usize = 64 * 1024 * 1024;

/// A file name with only letters, digits, dots, dashes and underscores, never empty.
pub fn safe_name(name: &str, fallback_ext: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '-');
    let base = if trimmed.is_empty() { "file" } else { trimmed };
    let mut out: String = base.chars().take(80).collect();
    if Path::new(&out).extension().is_none() {
        out.push('.');
        out.push_str(fallback_ext);
    }
    out
}

/// Asks where to save, then writes. False when the user cancelled.
#[tauri::command]
pub async fn save_text_file(
    app: AppHandle,
    name: String,
    contents: String,
) -> Result<bool, String> {
    if contents.len() > MAX_BYTES {
        return Err("The file is larger than 64 MB.".into());
    }
    let name = safe_name(&name, "txt");
    let ext = Path::new(&name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("txt")
        .to_string();
    let picked = app
        .dialog()
        .file()
        .set_file_name(&name)
        .add_filter(ext.to_uppercase(), &[ext.as_str()])
        .blocking_save_file();
    let Some(path) = picked else {
        return Ok(false);
    };
    let path = path.into_path().map_err(|e| e.to_string())?;
    std::fs::write(&path, contents).map_err(|e| e.to_string())?;
    Ok(true)
}

/// The app's own cache folder, private to the user, rather than a shared temp folder.
fn pages_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| e.to_string())?
        .join("pages");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    if std::fs::symlink_metadata(&dir)
        .map_err(|e| e.to_string())?
        .file_type()
        .is_symlink()
    {
        return Err("The pages folder is a link.".into());
    }
    Ok(dir)
}

/// Writes the page to a new file in the app's cache and opens it in the default browser,
/// outside the app.
#[tauri::command]
pub fn open_html_in_browser(app: AppHandle, name: String, html: String) -> Result<(), String> {
    if html.len() > MAX_BYTES {
        return Err("The page is larger than 64 MB.".into());
    }
    let dir = pages_dir(&app)?;
    let mut file = safe_name(&name, "html");
    if !file.to_ascii_lowercase().ends_with(".html") {
        file.push_str(".html");
    }
    let path = dir.join(format!(
        "{:x}-{file}",
        crate::tray::rand_token() & 0xffff_ffff
    ));
    // A new file only: nothing already there is followed or overwritten.
    let mut out = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    out.write_all(html.as_bytes()).map_err(|e| e.to_string())?;
    open_path(&path)
}

fn open_path(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let result = henia_core::process::spawn_detached(
        Command::new("rundll32")
            .arg("url.dll,FileProtocolHandler")
            .arg(path),
        0,
    );
    #[cfg(target_os = "macos")]
    let result = henia_core::process::spawn_detached(Command::new("open").arg(path), 0);
    #[cfg(all(unix, not(target_os = "macos")))]
    let result = henia_core::process::spawn_detached(Command::new("xdg-open").arg(path), 0);
    result.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_keep_to_plain_characters_and_get_an_extension() {
        assert_eq!(safe_name("report.html", "html"), "report.html");
        assert_eq!(safe_name("..\\..\\evil", "md"), "evil.md");
        assert_eq!(safe_name("a/b:c*d", "txt"), "a-b-c-d.txt");
        assert_eq!(safe_name("", "svg"), "file.svg");
        assert_eq!(safe_name("Отчёт", "md"), "Отчёт.md");
    }
}
