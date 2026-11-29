//! The tray icon, closing the window into the tray, notifications while it is hidden,
//! and one running app per data folder.
//!
//! The UI owns every word: it sends the menu, the tooltip and the notification texts
//! already translated, and gets the menu clicks back as `tray` events. So the shell
//! keeps no strings of its own and the tray speaks the language of the window.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, Runtime, WebviewWindow};
use tauri_plugin_notification::NotificationExt;

const TRAY: &str = "main";

/// Settings of the window and the tray, kept in the data folder.
#[derive(Clone, Serialize, Deserialize)]
pub struct ShellSettings {
    pub close_to_tray: bool,
    pub notify: bool,
    /// The hint that the app stayed in the tray was shown once.
    #[serde(default)]
    pub hinted: bool,
    /// The system-wide shortcut of Quick Entry; empty when off.
    #[serde(default = "default_quick_key")]
    pub quick_key: String,
}

fn default_quick_key() -> String {
    crate::quick::DEFAULT_KEY.into()
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            notify: true,
            hinted: false,
            quick_key: default_quick_key(),
        }
    }
}

pub struct Shell {
    file: PathBuf,
    pub settings: Mutex<ShellSettings>,
    /// Title and text of the hint, in the language of the UI.
    hint: Mutex<(String, String)>,
}

impl Shell {
    pub fn load(data: &Path) -> Self {
        let file = data.join("shell.json");
        let settings = std::fs::read_to_string(&file)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self {
            file,
            settings: Mutex::new(settings),
            hint: Mutex::new((String::new(), String::new())),
        }
    }

    fn save(&self, settings: &ShellSettings) {
        if let Ok(json) = serde_json::to_string(settings) {
            let _ = std::fs::write(&self.file, json);
        }
    }
}

fn settings(app: &AppHandle<impl Runtime>) -> ShellSettings {
    app.state::<Shell>()
        .settings
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default()
}

/// One line of the tray menu; an empty id is a separator.
#[derive(Deserialize)]
pub struct TrayItem {
    id: String,
    label: String,
    enabled: bool,
}

/// What the tray shows: `idle`, `busy` (a session works) or `attention` (one needs you).
#[derive(Deserialize)]
pub struct TrayState {
    status: String,
    tooltip: String,
    items: Vec<TrayItem>,
    hint_title: String,
    hint_body: String,
}

fn icon(status: &str) -> Option<Image<'static>> {
    let bytes: &[u8] = match status {
        "attention" => include_bytes!("../icons/tray-attention.png"),
        "busy" => include_bytes!("../icons/tray-busy.png"),
        _ => include_bytes!("../icons/tray-idle.png"),
    };
    Image::from_bytes(bytes).ok()
}

/// Brings the window back from the tray, the taskbar or behind other windows.
pub fn show(app: &AppHandle<impl Runtime>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Henia", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open])?;
    let mut tray = TrayIconBuilder::with_id(TRAY)
        .tooltip("Henia")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            let id = event.id().as_ref();
            if id == "open" {
                show(app);
                return;
            }
            // Opening a session or a new one needs the window; quitting is decided by the UI.
            if id != "quit" {
                show(app);
            }
            let _ = app.emit("tray", id.to_string());
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(image) = icon("idle") {
        tray = tray.icon(image);
    }
    tray.build(app)?;
    Ok(())
}

#[tauri::command]
pub fn update_tray(app: AppHandle, state: TrayState) -> Result<(), String> {
    let tray = app.tray_by_id(TRAY).ok_or("The tray icon is missing.")?;
    let menu = Menu::new(&app).map_err(|e| e.to_string())?;
    for item in state.items {
        if item.id.is_empty() {
            let separator = PredefinedMenuItem::separator(&app).map_err(|e| e.to_string())?;
            menu.append(&separator).map_err(|e| e.to_string())?;
        } else {
            let entry = MenuItem::with_id(&app, item.id, item.label, item.enabled, None::<&str>)
                .map_err(|e| e.to_string())?;
            menu.append(&entry).map_err(|e| e.to_string())?;
        }
    }
    tray.set_menu(Some(menu)).map_err(|e| e.to_string())?;
    tray.set_icon(icon(&state.status))
        .map_err(|e| e.to_string())?;
    tray.set_tooltip(Some(state.tooltip))
        .map_err(|e| e.to_string())?;
    if let Ok(mut hint) = app.state::<Shell>().hint.lock() {
        *hint = (state.hint_title, state.hint_body);
    }
    Ok(())
}

pub fn quick_key(app: &AppHandle<impl Runtime>) -> String {
    settings(app).quick_key
}

pub fn set_quick_key(app: &AppHandle<impl Runtime>, key: &str) {
    let shell = app.state::<Shell>();
    if let Ok(mut s) = shell.settings.lock() {
        s.quick_key = key.into();
        shell.save(&s);
    };
}

#[tauri::command]
pub fn get_shell_settings(app: AppHandle) -> ShellSettings {
    settings(&app)
}

#[tauri::command]
pub fn set_shell_settings(app: AppHandle, close_to_tray: bool, notify: bool) {
    let shell = app.state::<Shell>();
    let Ok(mut s) = shell.settings.lock() else {
        return;
    };
    s.close_to_tray = close_to_tray;
    s.notify = notify;
    shell.save(&s);
}

/// A system notification, only while the window is hidden and notifications are on.
#[tauri::command]
pub fn notify(app: AppHandle, title: String, body: String) {
    let hidden = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .is_some_and(|visible| !visible);
    if hidden && settings(&app).notify {
        let _ = app.notification().builder().title(title).body(body).show();
    }
}

#[tauri::command]
pub fn show_window(app: AppHandle) {
    show(&app);
}

/// The window's own color, behind the page: the frameless window keeps a one-pixel frame
/// for its shadow, which Windows fills with it. White by default, so it is set to the
/// app background of the theme.
#[tauri::command]
pub fn set_window_color(app: AppHandle, red: u8, green: u8, blue: u8) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_background_color(Some(tauri::window::Color(red, green, blue, 255)));
    }
}

/// Quits for good. The UI has stopped the running sessions before it calls this.
#[tauri::command]
pub fn quit_app(app: AppHandle) {
    // The window and the tray icon go at once; the rest happens off the main thread, so the
    // window never stops answering Windows while children are stopped.
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    if let Some(tray) = app.tray_by_id(TRAY) {
        let _ = tray.set_visible(false);
    }
    std::thread::spawn(move || {
        // Whatever hangs, Henia is gone by then.
        std::thread::spawn(|| {
            std::thread::sleep(QUIT_DEADLINE);
            std::process::exit(0);
        });
        // The browser, agents, MCP servers, commands and terminals, in one pass over the
        // processes, where no job object ends them.
        henia_core::process::stop_all();
        app.state::<crate::pty::Terminals>().close_all();
        app.exit(0);
    });
}

/// How long quitting may take before the process ends anyway.
const QUIT_DEADLINE: Duration = Duration::from_secs(4);

/// The close button: into the tray, or quit, as set. The first time it goes into the
/// tray a notification says where the app went.
pub fn on_close(window: &WebviewWindow, api: &tauri::CloseRequestApi) {
    let app = window.app_handle();
    let shell = app.state::<Shell>();
    let Ok(mut s) = shell.settings.lock() else {
        return;
    };
    if !s.close_to_tray {
        return;
    }
    api.prevent_close();
    let _ = window.hide();
    if !s.hinted {
        let (title, body) = shell.hint.lock().map(|h| h.clone()).unwrap_or_default();
        if !title.is_empty() {
            s.hinted = true;
            shell.save(&s);
            let _ = app.notification().builder().title(title).body(body).show();
        }
    }
}

/// One app per data folder. A running one listens on 127.0.0.1 and writes its port and a
/// random token to the data folder; a second start asks it to show its window and exits,
/// but only when the answer carries that token. After a crash the port may belong to
/// another program, which cannot know the token: the new start then takes the folder.
/// `None` when another app runs on this folder and was asked to show itself.
pub fn claim_folder(data: &Path) -> std::io::Result<Option<(TcpListener, String)>> {
    // A data folder named by HENIA_DATA_DIR may not exist yet on the first start.
    std::fs::create_dir_all(data)?;
    let file = data.join("instance.port");
    if let Some((port, token)) = std::fs::read_to_string(&file).ok().and_then(|s| {
        let (port, token) = s.trim().split_once(' ')?;
        Some((port.parse::<u16>().ok()?, token.to_string()))
    }) {
        if knock(port, &token) {
            return Ok(None);
        }
    }
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let token = format!("{:x}", rand_token());
    std::fs::write(&file, format!("{} {token}", listener.local_addr()?.port()))?;
    Ok(Some((listener, token)))
}

/// Whether another running Henia holds `data` (and was asked to show itself).
pub fn in_use(data: &Path) -> bool {
    std::fs::read_to_string(data.join("instance.port"))
        .ok()
        .and_then(|s| {
            let (port, token) = s.trim().split_once(' ')?;
            Some((port.parse::<u16>().ok()?, token.to_string()))
        })
        .is_some_and(|(port, token)| knock(port, &token))
}

/// Asks the app on `port` to show itself; true when it answered as this folder's Henia.
fn knock(port: u16, token: &str) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(400)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(800)));
    if stream
        .write_all(format!("show {token}\n").as_bytes())
        .is_err()
    {
        return false;
    }
    let mut answer = String::new();
    BufReader::new(stream).read_line(&mut answer).is_ok()
        && answer.trim() == format!("henia {token}")
}

/// A token nobody else can guess from the outside: time and process id, hashed.
pub(crate) fn rand_token() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default(),
    );
    h.write_u32(std::process::id());
    h.finish()
}

/// Shows the window whenever a second start knocks with the token, and says who it is.
pub fn serve_folder(listener: TcpListener, token: String, app: AppHandle) {
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut line = String::new();
            let Ok(reader) = stream.try_clone() else {
                continue;
            };
            if BufReader::new(reader).read_line(&mut line).is_ok()
                && line.trim() == format!("show {token}")
            {
                let _ = stream.write_all(format!("henia {token}\n").as_bytes());
                show(&app);
            }
        }
    });
}
