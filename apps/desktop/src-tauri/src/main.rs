//! The Henia desktop app. The core runs inside this process: its WebSocket server
//! listens on 127.0.0.1 with a fresh token, and the window gets the address
//! through the `core_endpoint` command. Nothing else needs to be started.
//!
//! The window is made at once, hidden, and the core opens in the background. The UI reads
//! the stages with `startup_status` and shows itself, with a splash screen when opening
//! takes long enough to notice.

// No console window next to the app in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod artifact;
mod datafolder;
mod explorer;
mod files;
mod media;
mod pty;
mod quick;
mod setup;
mod smoke;
mod tray;
mod updates;
mod voice;

use std::path::{Path, PathBuf};

use henia_core::data::{DataDir, Source};
use henia_core::diagnostics::{Diagnostics, DiagnosticsOwner, UiEntry};
use henia_core::{server, App, Starting};
use serde::{Deserialize, Serialize};
use tauri::{
    Manager, PhysicalPosition, PhysicalSize, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

/// How opening the core goes: the stage it is in, then the address the UI connects to
/// (with the access token) or why it could not open.
#[derive(Clone, Default, Serialize)]
struct Startup {
    stage: &'static str,
    endpoint: Option<String>,
    error: Option<String>,
    /// While the data folder moves: bytes copied and the total.
    progress: Option<(u64, u64)>,
    /// The chosen data folder is not there (a drive unplugged, a folder moved by hand):
    /// its path. Nothing opens; the window offers to find the data.
    missing: Option<String>,
}

struct Starter(tokio::sync::watch::Sender<Startup>);

impl Starter {
    fn set(&self, change: impl FnOnce(&mut Startup)) {
        self.0.send_modify(change);
    }
}

/// The stage of opening the core, for the splash screen.
#[tauri::command]
fn startup_status(starter: tauri::State<'_, Starter>) -> Startup {
    starter.0.borrow().clone()
}

#[tauri::command]
fn record_diagnostics(
    entries: Vec<UiEntry>,
    diagnostics: tauri::State<'_, Diagnostics>,
) -> Result<(), &'static str> {
    diagnostics.record_ui(entries)
}

/// The address of the core, once it listens.
#[tauri::command]
async fn core_endpoint(starter: tauri::State<'_, Starter>) -> Result<String, String> {
    let mut watch = starter.0.subscribe();
    let status = watch
        .wait_for(|s| s.endpoint.is_some() || s.error.is_some())
        .await
        .map_err(|e| e.to_string())?
        .clone();
    let endpoint = status.endpoint.ok_or(status.error.unwrap_or_default())?;
    // The UI asks for the core as soon as it loads.
    smoke::note("ui", &endpoint);
    Ok(endpoint)
}

/// The window shows itself when the UI is ready or puts up the splash screen; this shows
/// it anyway should the UI never get that far.
const SHOW_ANYWAY: std::time::Duration = std::time::Duration::from_secs(3);

/// Size and position of the window, kept in the data folder between runs.
#[derive(Serialize, Deserialize)]
struct Bounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
}

fn bounds_file(data: &Path) -> PathBuf {
    data.join("window.json")
}

fn save_bounds(window: &WebviewWindow, file: &Path) {
    let (Ok(position), Ok(size), Ok(maximized)) = (
        window.outer_position(),
        // Inner size: set_size on restore sets the inner size too.
        window.inner_size(),
        window.is_maximized(),
    ) else {
        return;
    };
    let bounds = Bounds {
        x: position.x,
        y: position.y,
        width: size.width,
        height: size.height,
        maximized,
    };
    if let Ok(json) = serde_json::to_string(&bounds) {
        let _ = std::fs::write(file, json);
    }
}

/// Puts the window back where it was, if that place is still on one of the screens.
fn restore_bounds(window: &WebviewWindow, file: &Path) {
    let Some(bounds) = std::fs::read_to_string(file)
        .ok()
        .and_then(|json| serde_json::from_str::<Bounds>(&json).ok())
    else {
        return;
    };
    let visible = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .any(|m| {
            let (p, s) = (m.position(), m.size());
            bounds.x + 100 > p.x
                && bounds.y >= p.y - 8
                && bounds.x < p.x + s.width as i32 - 100
                && bounds.y < p.y + s.height as i32 - 100
        });
    if !visible {
        return;
    }
    let _ = window.set_size(PhysicalSize::new(bounds.width, bounds.height));
    let _ = window.set_position(PhysicalPosition::new(bounds.x, bounds.y));
    if bounds.maximized {
        let _ = window.maximize();
    }
}

fn main() {
    // An agent started by Henia runs this executable as the stdio relay to Henia's tools:
    // no window, no core, nothing else.
    if std::env::args().nth(1).as_deref() == Some(henia_core::bridge::PROXY_FLAG) {
        std::process::exit(henia_core::bridge::run_stdio_proxy());
    }
    // A command of a session whose commands are isolated: this process limits itself and
    // starts it.
    if henia_core::sandbox::is_wrapper() {
        std::process::exit(henia_core::sandbox::run_wrapper());
    }
    // First: every child from here on ends with Henia, a crash included.
    henia_core::process::init();
    let diagnostics_owner = std::sync::Arc::new(std::sync::Mutex::new(None));
    let setup_diagnostics = diagnostics_owner.clone();
    let built = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(quick::plugin())
        .register_uri_scheme_protocol(artifact::SCHEME, |ctx, request| {
            artifact::serve(ctx.app_handle(), request)
        })
        .plugin(
            tauri_plugin_updater::Builder::new()
                .pubkey(updates::PUBKEY)
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            core_endpoint,
            startup_status,
            record_diagnostics,
            tray::update_tray,
            tray::get_shell_settings,
            tray::set_shell_settings,
            tray::notify,
            tray::show_window,
            tray::set_window_color,
            tray::quit_app,
            updates::get_update,
            updates::check_update,
            updates::set_update_settings,
            updates::install_update,
            media::read_image,
            explorer::fs_list,
            explorer::fs_git,
            explorer::fs_read,
            explorer::fs_reveal,
            pty::pty_shells,
            pty::pty_open,
            pty::pty_write,
            pty::pty_resize,
            pty::pty_close,
            quick::quick_hide,
            quick::get_quick_status,
            quick::set_quick_key,
            voice::voice_status,
            voice::voice_set_settings,
            voice::voice_download,
            voice::voice_cancel_download,
            voice::voice_delete_model,
            voice::voice_transcribe,
            files::save_text_file,
            files::open_html_in_browser,
            setup::open_url,
            setup::open_terminal,
            setup::create_sample_project,
            datafolder::data_folder,
            datafolder::data_check_move,
            datafolder::data_check_attach,
            datafolder::data_move,
            datafolder::data_attach
        ])
        .setup(move |app| {
            // Portable when a `data` folder sits next to the executable, see DataDir::locate.
            let (data, source) = DataDir::locate_with_source()?;
            // A chosen folder that is gone is never made again empty: that would look like
            // all the data was lost. The shell keeps its own files in the system's folder
            // meanwhile, and the window asks where the data is now.
            let missing = (source == Source::Chosen
                && henia_core::relocate::check_data(&data.path).is_err())
            .then(|| data.path.display().to_string());
            let fresh = !data.path.join("henia.db").exists();
            let opened = datafolder::Opened {
                data: data.clone(),
                source,
                fresh,
                move_error: Default::default(),
            };
            let data = match &missing {
                Some(_) => DataDir::system().ok_or("Cannot find a folder for Henia data.")?,
                None => data,
            };
            app.manage(opened);
            // A second start on the same data folder shows the running app and ends here.
            let Some((listener, token)) = tray::claim_folder(&data.path)? else {
                std::process::exit(0);
            };
            let owner = DiagnosticsOwner::open(&data.path);
            let diagnostics = owner.handle();
            diagnostics.record("native", "start", "begin", None);
            *setup_diagnostics.lock().unwrap() = Some(owner);
            app.manage(diagnostics.clone());
            // An update the user quit Henia with installs now, before the window opens; on
            // success this process ends here and the new version starts.
            let updater = updates::start(app.handle(), &data);
            updates::apply_at_start(app.handle(), &updater);
            tray::serve_folder(listener, token, app.handle().clone());
            app.manage(tray::Shell::load(&data.path));
            app.manage(quick::Registered::default());
            app.manage(pty::Terminals::default());
            app.manage(voice::Voice::new(&data));
            app.manage(quick::QuickPlace(
                data.portable.then(|| data.path.join("webview")),
            ));
            // The saved shortcut; a conflict leaves it off and Settings say why.
            let key = tray::quick_key(app.handle());
            let _ = quick::apply(app.handle(), &key);
            app.manage(updater);
            let (sender, _) = tokio::sync::watch::channel(Startup {
                stage: "core",
                missing: missing.clone(),
                ..Default::default()
            });
            app.manage(Starter(sender));
            let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title("Henia")
                .inner_size(1440.0, 900.0)
                .min_inner_size(1100.0, 680.0)
                .center()
                .visible(false)
                // The page takes dropped files itself (HTML5 drag and drop); on Windows the
                // webview's own drop handler would swallow them.
                .disable_drag_drop_handler()
                // The dark app background until the page sets its theme's.
                .background_color(tauri::window::Color(9, 11, 8, 255));
            // The app draws its own title bar. Windows and Linux: no system frame; the
            // window still resizes from its edges and keeps its shadow. macOS: the system
            // traffic lights stay, laid over the content.
            #[cfg(not(target_os = "macos"))]
            {
                builder = builder.decorations(false).shadow(true);
            }
            #[cfg(target_os = "macos")]
            {
                builder = builder
                    .title_bar_style(tauri::TitleBarStyle::Overlay)
                    .hidden_title(true);
            }
            if data.portable {
                // Local storage of the UI stays in the data folder too.
                builder = builder.data_directory(data.path.join("webview"));
            }
            // The window opens at the place it had last time, shown by the UI.
            let window = builder.build()?;
            // Maximized, the frameless window leaves a pixel outside its page, white until
            // painted; the UI sets the color of its theme with `set_window_color`.
            #[cfg(windows)]
            if let Ok(hwnd) = window.hwnd() {
                henia_winframe::install(hwnd.0 as isize, 9, 11, 8);
            }
            let file = bounds_file(&data.path);
            restore_bounds(&window, &file);
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let starter = handle.state::<Starter>();
                let stage = |stage| {
                    diagnostics.record("startup", stage, "state", None);
                    starter.set(|s| s.stage = stage);
                };
                if missing.is_some() {
                    return;
                }
                // A move asked for in Settings: done before anything opens the database.
                let moving = data.clone();
                let mover = handle.clone();
                let moved = tauri::async_runtime::spawn_blocking(move || {
                    let starter = mover.state::<Starter>();
                    datafolder::finish_move(&moving, &mut |done, total| {
                        starter.set(|s| {
                            s.stage = "moving";
                            s.progress = Some((done, total));
                        });
                        Ok(())
                    })
                })
                .await
                .ok()
                .flatten();
                match moved {
                    Some(Ok(_)) => {
                        let _ = std::fs::remove_file(data.path.join("instance.port"));
                        handle.restart();
                    }
                    Some(Err(error)) => {
                        let opened = handle.state::<datafolder::Opened>();
                        if let Ok(mut slot) = opened.move_error.lock() {
                            *slot = Some(error);
                        }
                        starter.set(|s| s.progress = None);
                    }
                    None => {}
                }
                let opened = App::open_with_diagnostics(
                    &data,
                    &|step| {
                        stage(match step {
                            Starting::Database => "database",
                            Starting::Sessions => "sessions",
                            Starting::Services => "services",
                        })
                    },
                    diagnostics.clone(),
                );
                stage("server");
                let started = match opened {
                    Ok(core) => server::start(core, 0).await,
                    Err(error) => Err(error),
                };
                match started {
                    Ok(server) => {
                        diagnostics.record("startup", "ready", "end", Some("ok"));
                        let endpoint = format!(
                            "ws://127.0.0.1:{}/ws?token={}",
                            server.addr.port(),
                            server.token
                        );
                        smoke::note("window", &endpoint);
                        starter.set(|s| {
                            s.stage = "ready";
                            s.endpoint = Some(endpoint);
                        });
                    }
                    Err(error) => {
                        diagnostics.record("startup", "failure", "end", Some("error"));
                        eprintln!("henia: {error}");
                        starter.set(|s| s.error = Some(error));
                    }
                }
            });
            let shown = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(SHOW_ANYWAY).await;
                let hidden = shown
                    .get_webview_window("main")
                    .is_some_and(|w| !w.is_visible().unwrap_or(true));
                if hidden {
                    tray::show(&shown);
                }
            });
            tray::build(app.handle())?;
            let watched = window.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    save_bounds(&watched, &file);
                    tray::on_close(&watched, api);
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!());
    let code = match built {
        Ok(app) => app.run_return(|_, _| {}),
        Err(error) => {
            eprintln!("henia: {error}");
            1
        }
    };
    let owner = diagnostics_owner.lock().unwrap().take();
    if let Some(owner) = owner {
        owner.handle().record("native", "shutdown", "end", None);
        let _ = owner.shutdown(std::time::Duration::from_secs(2));
    }
    std::process::exit(code);
}
