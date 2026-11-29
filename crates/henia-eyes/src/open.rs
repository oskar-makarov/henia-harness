//! Picking the driver from what `app_open` was given, the permission each choice needs, and
//! the list of devices, emulators, simulators and windows the agent can open.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::android::{self, AndroidDriver, AndroidSpec};
use crate::driver::{Driver, Host};
use crate::flutter::{self, FlutterDriver};
use crate::ios::{self, IosDriver, IosSpec};
use crate::win::DesktopSpec;

/// A native app to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spec {
    Android(AndroidSpec),
    Ios(IosSpec),
    Desktop(DesktopSpec),
}

/// A native target, with the Flutter VM service when the app is a debug Flutter app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub spec: Spec,
    /// `Some("")` finds the VM service itself (Android, from logcat).
    pub flutter: Option<String>,
}

fn text(args: &Value, key: &str) -> Option<String> {
    args[key]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// Reads a native target from `app_open`'s arguments; `None` when they name a web app.
pub fn parse(args: &Value, project: &std::path::Path) -> Result<Option<Target>, String> {
    let platform = text(args, "platform").map(|p| p.to_lowercase());
    let path = |p: String| {
        let p = PathBuf::from(p);
        if p.is_absolute() {
            p
        } else {
            project.join(p)
        }
    };
    let app = text(args, "app");
    let package = text(args, "package");
    let bundle = text(args, "bundle_id");
    let device = text(args, "device");
    let window = text(args, "window");
    let process = text(args, "process");
    let flutter = match &args["flutter"] {
        Value::String(s) if matches!(s.trim(), "auto" | "true") => Some(String::new()),
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Bool(true) => Some(String::new()),
        _ => None,
    };
    let wait = Duration::from_secs(args["wait_seconds"].as_u64().unwrap_or(120).clamp(5, 900));
    let ext = app
        .as_deref()
        .and_then(|a| a.rsplit('.').next())
        .map(str::to_lowercase);
    let kind = match platform.as_deref() {
        Some("android") => "android",
        Some("ios") => "ios",
        Some("desktop" | "windows" | "macos" | "linux") => "desktop",
        Some(other) => {
            return Err(format!(
                "`{other}` is not a platform: use android, ios or desktop."
            ))
        }
        None if package.is_some() || ext.as_deref() == Some("apk") => "android",
        None if bundle.is_some() => "ios",
        None if window.is_some() || process.is_some() => "desktop",
        None if ext.as_deref() == Some("app") && device.is_some() => "ios",
        None if app.is_some() => "desktop",
        None if device.is_some() => "android",
        None if flutter.is_some() => "desktop",
        None => return Ok(None),
    };
    let spec = match kind {
        "android" => Spec::Android(AndroidSpec {
            device,
            package,
            apk: app.filter(|a| a.to_lowercase().ends_with(".apk")).map(path),
            headless: args["headless"].as_bool().unwrap_or(false),
            wait,
        }),
        "ios" => Spec::Ios(IosSpec {
            device,
            bundle,
            app: app.map(path),
            wait,
        }),
        _ => Spec::Desktop(DesktopSpec {
            window,
            process,
            exe: app.map(|a| {
                // A bare program name (notepad.exe) is found on PATH by the system.
                if a.contains('/') || a.contains('\\') {
                    path(a)
                } else {
                    PathBuf::from(a)
                }
            }),
            args: args["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default(),
            cwd: text(args, "cwd").map(path),
            wait,
        }),
    };
    Ok(Some(Target { spec, flutter }))
}

impl Target {
    /// Opening starts, installs or boots something (plan mode does not).
    pub fn starts(&self) -> bool {
        match &self.spec {
            Spec::Android(a) => {
                a.package.is_some()
                    || a.apk.is_some()
                    || a.device
                        .as_deref()
                        .is_some_and(|d| !d.starts_with("emulator-") && d != "emulator")
            }
            Spec::Ios(i) => i.bundle.is_some() || i.app.is_some(),
            Spec::Desktop(d) => d.exe.is_some(),
        }
    }

    /// The permission rule an "always" answer saves.
    pub fn rule(&self) -> String {
        let flutter = if self.flutter.is_some() {
            ":flutter"
        } else {
            ""
        };
        match &self.spec {
            Spec::Android(a) => format!(
                "tool:app_open:android:{}:{}{flutter}",
                a.device.as_deref().unwrap_or("default"),
                a.apk
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .or_else(|| a.package.clone())
                    .unwrap_or_else(|| "screen".into())
            ),
            Spec::Ios(i) => format!(
                "tool:app_open:ios:{}:{}{flutter}",
                i.device.as_deref().unwrap_or("booted"),
                i.app
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .or_else(|| i.bundle.clone())
                    .unwrap_or_else(|| "screen".into())
            ),
            Spec::Desktop(d) => match &d.exe {
                // The program, the folder it runs in and its arguments, each unambiguous.
                Some(exe) => format!(
                    "tool:app_open:exe:{}:{}:{}{flutter}",
                    canonical(exe),
                    d.cwd.as_deref().map(canonical).unwrap_or_default(),
                    serde_json::to_string(&d.args).unwrap_or_default()
                ),
                // A program by its name, or a window by its title: never mixed up.
                None => match process_name(d) {
                    Some(name) => format!("tool:app_open:process:{name}{flutter}"),
                    None => format!(
                        "tool:app_open:title:{}{flutter}",
                        d.window.clone().unwrap_or_default()
                    ),
                },
            },
        }
    }

    /// Whether "always" may be offered: a window known only by its title or by a process
    /// number is another window next time.
    pub fn can_always(&self) -> bool {
        match &self.spec {
            Spec::Desktop(d) if d.exe.is_none() => process_name(d).is_some(),
            _ => true,
        }
    }

    /// What the permission prompt shows.
    pub fn shown(&self) -> String {
        let flutter = match &self.flutter {
            Some(url) if !url.is_empty() => format!(", Flutter inspector at {url}"),
            Some(_) => ", with the Flutter inspector".into(),
            None => String::new(),
        };
        match &self.spec {
            Spec::Android(a) => format!(
                "app_open on Android {}: {}{flutter}",
                a.device.as_deref().unwrap_or("(the connected device)"),
                a.apk
                    .as_ref()
                    .map(|p| format!("install and start {}", p.display()))
                    .or_else(|| a.package.as_ref().map(|p| format!("start {p}")))
                    .unwrap_or_else(|| "look at the screen".into())
            ),
            Spec::Ios(i) => format!(
                "app_open on the iOS simulator {}: {}{flutter}",
                i.device.as_deref().unwrap_or("(booted)"),
                i.app
                    .as_ref()
                    .map(|p| format!("install and start {}", p.display()))
                    .or_else(|| i.bundle.as_ref().map(|b| format!("start {b}")))
                    .unwrap_or_else(|| "look at the screen".into())
            ),
            Spec::Desktop(d) => match &d.exe {
                Some(exe) => format!(
                    "app_open: start {} {}{flutter}",
                    exe.display(),
                    d.args.join(" ")
                ),
                None => format!(
                    "app_open: look at and use the window {}{flutter}",
                    match (&d.window, &d.process) {
                        (Some(w), Some(p)) => format!("\"{w}\" of {p}"),
                        (Some(w), None) => format!("\"{w}\""),
                        (None, Some(p)) => p.clone(),
                        (None, None) => "of the Flutter app".into(),
                    }
                ),
            },
        }
    }
}

/// The program a desktop spec names, as its rule says it: lower case, without `.exe`. None for a
/// window known only by its title or by a process number.
fn process_name(d: &DesktopSpec) -> Option<String> {
    let name = d
        .process
        .as_deref()?
        .trim()
        .trim_end_matches(".exe")
        .trim()
        .to_lowercase();
    (!name.is_empty() && !name.chars().all(|c| c.is_ascii_digit())).then_some(name)
}

/// A path as the system resolves it, when it exists; a bare program name stays as given.
fn canonical(path: &std::path::Path) -> String {
    path.canonicalize()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| path.display().to_string())
}

async fn desktop(host: Arc<dyn Host>, spec: DesktopSpec) -> Result<Arc<dyn Driver>, String> {
    if cfg!(windows) {
        Ok(Arc::new(crate::win::WindowsDriver::open(host, spec).await?))
    } else if cfg!(target_os = "macos") {
        Ok(Arc::new(crate::mac::MacDriver::open(host, spec).await?))
    } else {
        Ok(Arc::new(crate::linux::LinuxDriver::open(host, spec).await?))
    }
}

/// Opens the driver a target names.
pub async fn open(host: Arc<dyn Host>, target: Target) -> Result<Arc<dyn Driver>, String> {
    let Target { spec, flutter } = target;
    // A debug Flutter app on the desktop is found by the process its VM service runs in.
    let mut inspector = None;
    if let Some(url) = flutter.as_deref().filter(|u| !u.is_empty()) {
        inspector = Some(flutter::inspector(url).await?);
    }
    let base: Arc<dyn Driver> = match spec {
        Spec::Android(a) => {
            let driver = AndroidDriver::open(host, a).await?;
            if flutter.as_deref() == Some("") {
                match driver.flutter_service().await {
                    Some(url) => match flutter::inspector(&url).await {
                        Ok(i) => inspector = Some(i),
                        Err(e) => {
                            driver_close(&driver).await;
                            return Err(e);
                        }
                    },
                    None => {
                        driver_close(&driver).await;
                        return Err("No Dart VM service in the app's log: run it with `flutter run` (debug), or give its address as `flutter`.".into());
                    }
                }
            }
            Arc::new(driver)
        }
        Spec::Ios(i) => Arc::new(IosDriver::open(host, i).await?),
        Spec::Desktop(mut d) => {
            if d.window.is_none() && d.process.is_none() && d.exe.is_none() {
                match inspector.as_ref().and_then(|i| i.pid) {
                    Some(pid) => d.process = Some(pid.to_string()),
                    None => return Err(
                        "Name the app: `window`, `process`, `app`, or a Flutter `flutter` address."
                            .into(),
                    ),
                }
            }
            desktop(host, d).await?
        }
    };
    Ok(match inspector {
        Some(i) => Arc::new(FlutterDriver::new(base, i)),
        None => base,
    })
}

async fn driver_close(d: &AndroidDriver) {
    crate::driver::Driver::close(d).await;
}

/// What the agent can open now, as text.
pub async fn list(host: Arc<dyn Host>) -> String {
    let mut out = Vec::new();
    match android::find_adb() {
        Some(adb) => {
            match android::devices(&adb).await {
                Ok(devices) if !devices.is_empty() => {
                    out.push("Android devices (give `device`):".to_string());
                    for d in devices {
                        out.push(format!(
                            "- {} ({}{})",
                            d.serial,
                            d.state,
                            d.model.map(|m| format!(", {m}")).unwrap_or_default()
                        ));
                    }
                }
                Ok(_) => out.push("Android devices: none connected.".into()),
                Err(e) => out.push(format!("Android devices: {e}")),
            }
            if let Some(emulator) = android::find_emulator() {
                let avds = android::avds(&emulator).await;
                if !avds.is_empty() {
                    out.push(format!(
                        "Android emulators Henia can start (give the name as `device`): {}.",
                        avds.join(", ")
                    ));
                }
            }
        }
        None => out.push(format!("Android: {}", android::INSTALL)),
    }
    if cfg!(target_os = "macos") {
        match ios::simulators().await {
            Ok(sims) => {
                out.push("iOS simulators (give the name or UDID as `device`):".into());
                for s in sims.iter().filter(|s| s.available).take(30) {
                    out.push(format!("- {} ({}, {}) {}", s.name, s.os, s.state, s.udid));
                }
                if ios::find_idb().is_none() {
                    out.push(format!("  {}", ios::NEED_IDB));
                }
            }
            Err(e) => out.push(format!("iOS simulators: {e}")),
        }
    }
    let windows = desktop_windows(host).await;
    match windows {
        Ok(list) if !list.is_empty() => {
            out.push("Windows on this desktop (give `window` or `process`):".into());
            out.extend(list.into_iter().take(40).map(|w| format!("- {w}")));
        }
        Ok(_) => out.push("Windows on this desktop: none with a title.".into()),
        Err(e) => out.push(format!("Windows on this desktop: {e}")),
    }
    out.join("\n")
}

async fn desktop_windows(host: Arc<dyn Host>) -> Result<Vec<String>, String> {
    if cfg!(windows) {
        let uia = crate::win::Uia::new(host)?;
        let list = uia.windows().await;
        uia.stop().await;
        Ok(list?
            .into_iter()
            .map(|w| format!("\"{}\" ({}, {}x{})", w.title, w.process, w.width, w.height))
            .collect())
    } else if cfg!(target_os = "macos") {
        let start = crate::mac::starter(&host).await?;
        let helper = crate::run::LineHelper::new("macOS Accessibility");
        let apps = helper
            .call(
                host.as_ref(),
                &start,
                &serde_json::json!({ "op": "apps" }),
                Duration::from_secs(20),
            )
            .await;
        helper.stop().await;
        Ok(crate::mac::apps_of(&apps?)
            .into_iter()
            .flat_map(|a| {
                a.windows
                    .into_iter()
                    .map(move |w| format!("\"{w}\" ({})", a.name))
            })
            .collect())
    } else {
        let start = crate::linux::starter(&host)?;
        let helper = crate::run::LineHelper::new("AT-SPI");
        let apps = helper
            .call(
                host.as_ref(),
                &start,
                &serde_json::json!({ "op": "apps" }),
                Duration::from_secs(20),
            )
            .await;
        helper.stop().await;
        Ok(crate::linux::apps_of(&apps?)
            .into_iter()
            .flat_map(|a| {
                a.windows
                    .into_iter()
                    .map(move |w| format!("\"{w}\" ({})", a.name))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec(args: Value) -> Option<Target> {
        parse(&args, std::path::Path::new("/work/app")).unwrap()
    }

    #[test]
    fn the_target_picks_the_driver() {
        assert_eq!(spec(json!({ "url": "http://localhost:5173" })), None);
        assert_eq!(spec(json!({})), None);
        let Some(Target {
            spec: Spec::Android(a),
            flutter: None,
        }) = spec(json!({ "package": "com.example.app", "device": "Pixel_6" }))
        else {
            panic!("android")
        };
        assert_eq!(a.device.as_deref(), Some("Pixel_6"));
        let Some(Target {
            spec: Spec::Android(a),
            ..
        }) = spec(json!({ "app": "build/app-debug.apk" }))
        else {
            panic!("apk")
        };
        assert!(a.apk.unwrap().ends_with("build/app-debug.apk"));
        assert!(matches!(
            spec(json!({ "bundle_id": "com.example.App" })).map(|t| t.spec),
            Some(Spec::Ios(_))
        ));
        assert!(matches!(
            spec(json!({ "app": "Build/Runner.app", "device": "iPhone 16" })).map(|t| t.spec),
            Some(Spec::Ios(_))
        ));
        let Some(Target {
            spec: Spec::Desktop(d),
            ..
        }) = spec(json!({ "app": "notepad.exe", "args": ["a.txt"] }))
        else {
            panic!("exe")
        };
        assert_eq!(d.exe, Some(PathBuf::from("notepad.exe")));
        assert_eq!(d.args, vec!["a.txt".to_string()]);
        assert!(matches!(
            spec(json!({ "window": "Untitled" })).map(|t| t.spec),
            Some(Spec::Desktop(_))
        ));
        assert!(matches!(
            spec(json!({ "device": "emulator-5554" })).map(|t| t.spec),
            Some(Spec::Android(_))
        ));
        let t = spec(json!({ "package": "com.x", "flutter": true })).unwrap();
        assert_eq!(t.flutter.as_deref(), Some(""));
        assert!(parse(&json!({ "platform": "symbian" }), std::path::Path::new("/")).is_err());
    }

    #[test]
    fn rules_name_what_is_allowed() {
        let t = spec(json!({ "package": "com.example.app", "device": "emulator-5554" })).unwrap();
        assert_eq!(
            t.rule(),
            "tool:app_open:android:emulator-5554:com.example.app"
        );
        assert!(t.starts());
        let t = spec(json!({ "device": "emulator-5554" })).unwrap();
        assert_eq!(t.rule(), "tool:app_open:android:emulator-5554:screen");
        assert!(!t.starts(), "looking at a running emulator starts nothing");
        let t = spec(json!({ "window": "Notes", "process": "Obsidian.exe" })).unwrap();
        assert_eq!(t.rule(), "tool:app_open:process:obsidian");
        assert!(!t.starts());
        assert!(t.can_always());
        assert!(t.shown().contains("\"Notes\" of Obsidian.exe"));
        // A title or a process number names another window next time.
        assert!(!spec(json!({ "window": "Notes" })).unwrap().can_always());
        assert!(!spec(json!({ "process": "4242" })).unwrap().can_always());
        assert!(!spec(json!({ "process": "4242.exe" })).unwrap().can_always());
        assert!(!spec(json!({ "process": " .exe " })).unwrap().can_always());
        // A title never takes a rule of a program, nor the other way round.
        assert_eq!(
            spec(json!({ "window": "obsidian" })).unwrap().rule(),
            "tool:app_open:title:obsidian"
        );
        let t = spec(json!({ "app": "C:/apps/tool.exe", "args": ["--a b", "c"], "flutter": "http://127.0.0.1:5000/a=/" }))
            .unwrap();
        assert!(
            t.rule().starts_with("tool:app_open:exe:C:/apps/tool.exe:"),
            "{}",
            t.rule()
        );
        assert!(
            t.rule().ends_with(r#":["--a b","c"]:flutter"#),
            "{}",
            t.rule()
        );
        assert!(t.starts());
        // Arguments that read the same joined by spaces are different rules.
        let one = spec(json!({ "app": "tool.exe", "args": ["a b"] }))
            .unwrap()
            .rule();
        let two = spec(json!({ "app": "tool.exe", "args": ["a", "b"] }))
            .unwrap()
            .rule();
        assert_ne!(one, two);
    }
}
