//! Quick Entry: a system-wide shortcut (Ctrl+Alt+Space unless changed) opens a small
//! window over everything with a prompt field. The window sends the prompt to the main
//! window as an event; it never talks to the core itself.
//!
//! The shortcut is registered with the operating system. When another program holds it,
//! registering fails: that is the conflict the settings show.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Mutex;

use serde::Serialize;
use tauri::{
    AppHandle, Emitter, Manager, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

pub const LABEL: &str = "quick";
pub const DEFAULT_KEY: &str = "Ctrl+Alt+Space";

/// Where the quick window keeps its web storage: the folder of the main window in
/// portable mode, so nothing lands outside it.
pub struct QuickPlace(pub Option<PathBuf>);

/// The shortcut that is registered now, if any.
#[derive(Default)]
pub struct Registered(pub Mutex<Option<Shortcut>>);

#[derive(Clone, Serialize)]
pub struct QuickStatus {
    /// As saved, in the form the settings show: `Ctrl+Alt+Space`. Empty when off.
    pub key: String,
    /// True when the system accepted it.
    pub active: bool,
    /// Why it is not active: another program holds it, or it cannot be a shortcut.
    pub error: Option<String>,
}

/// Parses a shortcut as written in the settings. Needs at least one modifier, so a plain
/// key is never taken from every other program.
pub fn parse(key: &str) -> Result<Shortcut, String> {
    let parts: Vec<&str> = key.split('+').map(str::trim).collect();
    let modifiers = [
        "ctrl",
        "control",
        "alt",
        "option",
        "shift",
        "super",
        "cmd",
        "command",
        "commandorcontrol",
        "cmdorctrl",
        "meta",
    ];
    if parts.len() < 2
        || !parts[..parts.len() - 1]
            .iter()
            .all(|p| modifiers.contains(&p.to_ascii_lowercase().as_str()))
    {
        return Err("A shortcut needs a modifier, such as Ctrl or Alt, and one key.".into());
    }
    Shortcut::from_str(key).map_err(|e| e.to_string())
}

/// Registers `key` instead of the shortcut held now. On failure the old one stays.
pub fn apply<R: Runtime>(app: &AppHandle<R>, key: &str) -> QuickStatus {
    let state = app.state::<Registered>();
    let Ok(mut held) = state.0.lock() else {
        return QuickStatus {
            key: key.into(),
            active: false,
            error: Some("Busy.".into()),
        };
    };
    let shortcuts = app.global_shortcut();
    if key.is_empty() {
        if let Some(old) = held.take() {
            let _ = shortcuts.unregister(old);
        }
        return QuickStatus {
            key: String::new(),
            active: false,
            error: None,
        };
    }
    let shortcut = match parse(key) {
        Ok(s) => s,
        Err(error) => {
            return QuickStatus {
                key: key.into(),
                active: false,
                error: Some(error),
            }
        }
    };
    if *held == Some(shortcut) {
        return QuickStatus {
            key: key.into(),
            active: true,
            error: None,
        };
    }
    if let Err(error) = shortcuts.register(shortcut) {
        return QuickStatus {
            key: key.into(),
            active: false,
            error: Some(format!(
                "Another program uses this shortcut, or the system refused it: {error}"
            )),
        };
    }
    if let Some(old) = held.replace(shortcut) {
        let _ = shortcuts.unregister(old);
    }
    QuickStatus {
        key: key.into(),
        active: true,
        error: None,
    }
}

/// The plugin, with the handler that toggles the quick window.
pub fn plugin<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                toggle(app);
            }
        })
        .build()
}

fn window<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<WebviewWindow<R>> {
    if let Some(w) = app.get_webview_window(LABEL) {
        return Ok(w);
    }
    let mut builder = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::default())
        .title("Henia")
        .inner_size(640.0, 196.0)
        .resizable(false)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(true)
        .center()
        .visible(false);
    if let Some(dir) = &app.state::<QuickPlace>().0 {
        builder = builder.data_directory(dir.clone());
    }
    let window = builder.build()?;
    // Like a launcher: clicking elsewhere puts it away.
    let hidden = window.clone();
    window.on_window_event(move |e| {
        if let WindowEvent::Focused(false) = e {
            let _ = hidden.hide();
        }
    });
    Ok(window)
}

/// Shows the quick window in the middle of the screen, or hides it when it is up.
pub fn toggle<R: Runtime>(app: &AppHandle<R>) {
    let Ok(w) = window(app) else {
        return;
    };
    if w.is_visible().unwrap_or(false) {
        let _ = w.hide();
        return;
    }
    let _ = w.center();
    let _ = w.show();
    let _ = w.set_focus();
    let _ = app.emit_to(LABEL, "quick:shown", ());
}

#[tauri::command]
pub fn quick_hide(app: AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.hide();
    }
}

#[tauri::command]
pub fn get_quick_status(app: AppHandle) -> QuickStatus {
    let key = crate::tray::quick_key(&app);
    let active = app
        .state::<Registered>()
        .0
        .lock()
        .map(|h| h.is_some())
        .unwrap_or(false);
    let error = (!active && !key.is_empty()).then(|| "The shortcut is not active.".to_string());
    QuickStatus { key, active, error }
}

/// Registers the new shortcut and keeps it only when the system took it.
#[tauri::command]
pub fn set_quick_key(app: AppHandle, key: String) -> QuickStatus {
    let key = key.trim().to_string();
    let status = apply(&app, &key);
    if status.error.is_none() {
        crate::tray::set_quick_key(&app, &key);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shortcut_needs_a_modifier_and_a_key() {
        assert!(parse(DEFAULT_KEY).is_ok());
        assert!(parse("Ctrl+Shift+K").is_ok());
        assert!(parse("CommandOrControl+Alt+Space").is_ok());
        assert!(parse("Space").is_err());
        assert!(parse("K+Ctrl").is_err());
        assert!(parse("").is_err());
        assert!(parse("Ctrl+Nonsense").is_err());
    }
}
