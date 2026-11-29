//! Android apps of any kind (Kotlin, Java, Compose, Flutter, React Native) on a device or an
//! emulator, through `adb`: `screencap` for the shot, `uiautomator dump` for the tree,
//! `input` for taps, text, swipes and keys, `am` to start and stop, `logcat` for the logs.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use henia_protocol::{AppPlatform, AppTarget, AppTheme, UiRect};
use quick_xml::events::Event;

use crate::driver::{Action, Applied, Driver, Host, Logs, Shot, View};
use crate::keys;
use crate::run::{on_path, run, Output};
use crate::tree::{Flat, Node, Tree, Unit};

const SHORT: Duration = Duration::from_secs(20);

pub const INSTALL: &str = "Henia needs adb, from the Android SDK platform-tools: install Android Studio (its SDK Manager adds platform-tools), or the command-line tools from developer.android.com/tools/releases/platform-tools, then set ANDROID_HOME or put platform-tools on PATH.";

/// The Android SDK folders Henia looks in: `ANDROID_HOME`, `ANDROID_SDK_ROOT`, then where
/// Android Studio puts it.
pub fn sdk_dirs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            out.push(PathBuf::from(v));
        }
    }
    if cfg!(windows) {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            out.push(PathBuf::from(local).join("Android").join("Sdk"));
        }
    } else if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        out.push(home.join("Library/Android/sdk"));
        out.push(home.join("Android/Sdk"));
    }
    out
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// `adb`, from the SDK or PATH.
pub fn find_adb() -> Option<PathBuf> {
    sdk_dirs()
        .into_iter()
        .map(|d| d.join("platform-tools").join(exe("adb")))
        .find(|p| p.is_file())
        .or_else(|| on_path("adb"))
}

/// The emulator program, from the SDK or PATH.
pub fn find_emulator() -> Option<PathBuf> {
    sdk_dirs()
        .into_iter()
        .map(|d| d.join("emulator").join(exe("emulator")))
        .find(|p| p.is_file())
        .or_else(|| on_path("emulator"))
}

/// One line of `adb devices -l`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    /// `device`, `offline`, `unauthorized`...
    pub state: String,
    pub model: Option<String>,
}

impl Device {
    pub fn emulator(&self) -> bool {
        self.serial.starts_with("emulator-")
    }
}

pub fn parse_devices(text: &str) -> Vec<Device> {
    text.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            let model = parts
                .find_map(|p| p.strip_prefix("model:"))
                .map(|m| m.replace('_', " "));
            Some(Device {
                serial,
                state,
                model,
            })
        })
        .collect()
}

/// The density in dpi from `wm density`: the override when there is one.
pub fn parse_density(text: &str) -> Option<f64> {
    let read = |key: &str| {
        text.lines()
            .find_map(|l| l.trim().strip_prefix(key))
            .and_then(|v| v.trim().parse::<f64>().ok())
    };
    read("Override density:").or_else(|| read("Physical density:"))
}

/// `package/activity` of the focused window from `dumpsys window`: the focused window, else
/// the focused app (a headless emulator has no focused window, `mCurrentFocus=null`).
pub fn parse_focus(text: &str) -> Option<(String, String)> {
    let component = |key: &str| {
        text.lines().filter(|l| l.contains(key)).find_map(|line| {
            line.split_whitespace()
                .map(|w| w.trim_end_matches('}'))
                .find(|w| w.contains('/') && !w.contains('='))
        })
    };
    let word = component("mCurrentFocus=")
        .or_else(|| component("mFocusedApp="))
        .or_else(|| component("topResumedActivity="))?;
    let (pkg, activity) = word.split_once('/')?;
    let activity = if let Some(short) = activity.strip_prefix('.') {
        format!("{pkg}.{short}")
    } else {
        activity.to_string()
    };
    Some((pkg.to_string(), activity))
}

/// `[x1,y1][x2,y2]`.
pub fn parse_bounds(text: &str) -> Option<UiRect> {
    let nums: Vec<f64> = text
        .split(|c: char| !(c.is_ascii_digit() || c == '-'))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse().ok())
        .collect();
    match nums.as_slice() {
        [x1, y1, x2, y2] => Some(UiRect {
            x: *x1,
            y: *y1,
            width: (x2 - x1).max(0.0),
            height: (y2 - y1).max(0.0),
        }),
        _ => None,
    }
}

/// The role of an Android view class.
pub fn role(class: &str, clickable: bool, checkable: bool, scrollable: bool) -> &'static str {
    let short = class.rsplit('.').next().unwrap_or(class);
    match short {
        "Button"
        | "ImageButton"
        | "MaterialButton"
        | "FloatingActionButton"
        | "ExtendedFloatingActionButton" => "button",
        "EditText" | "TextInputEditText" | "AutoCompleteTextView" | "SearchView" => "textbox",
        "CheckBox" | "CheckedTextView" => "checkbox",
        "RadioButton" => "radio",
        "Switch" | "SwitchCompat" | "SwitchMaterial" | "ToggleButton" => "switch",
        "Spinner" => "combobox",
        "SeekBar" | "RatingBar" | "Slider" => "slider",
        "ProgressBar" => "progressbar",
        "ImageView" => {
            if clickable {
                "button"
            } else {
                "image"
            }
        }
        "TextView" => {
            if clickable {
                "button"
            } else if checkable {
                "checkbox"
            } else {
                "text"
            }
        }
        "RecyclerView" | "ListView" | "GridView" | "ExpandableListView" => "list",
        "ScrollView" | "HorizontalScrollView" | "NestedScrollView" | "ViewPager" | "ViewPager2" => {
            "scroll"
        }
        "TabLayout" | "TabWidget" => "tablist",
        "Toolbar" | "ActionBar" => "toolbar",
        "WebView" => "group",
        _ if checkable => "checkbox",
        _ if scrollable => "scroll",
        _ if clickable => "button",
        _ => "group",
    }
}

/// Converts `uiautomator dump` XML into the common tree. `density` is in dpi.
pub fn convert(xml: &str, width: f64, height: f64, density: f64) -> Result<Tree, String> {
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut flat: Vec<Flat> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| format!("The uiautomator dump is not valid XML: {e}"))?;
        let (start, empty) = match &event {
            Event::Start(e) => (Some(e.clone()), false),
            Event::Empty(e) => (Some(e.clone()), true),
            Event::End(e) => {
                if e.name().as_ref() == "node" {
                    stack.pop();
                }
                (None, false)
            }
            Event::Eof => break,
            _ => (None, false),
        };
        if let Some(e) = start {
            if e.name().as_ref() != "node" {
                buf.clear();
                continue;
            }
            let mut attr = std::collections::HashMap::new();
            for a in e.attributes().flatten() {
                let key = a.key.as_ref().to_string();
                let value = a
                    .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                    .map(|v| v.into_owned())
                    .unwrap_or_else(|_| a.value.to_string());
                attr.insert(key, value);
            }
            let get = |k: &str| attr.get(k).map(String::as_str).unwrap_or_default();
            let flag = |k: &str| get(k) == "true";
            let class = get("class");
            let (clickable, checkable, scrollable) = (
                flag("clickable") || flag("long-clickable"),
                flag("checkable"),
                flag("scrollable"),
            );
            let mut role = role(class, clickable, checkable, scrollable);
            let editable = role == "textbox" || class.ends_with("EditText");
            if editable {
                role = "textbox";
            }
            let secret = flag("password");
            // An empty field shows its hint as its text: that is a label, not a value.
            let hint = get("hint").trim();
            let shows_hint = !hint.is_empty() && get("text") == hint;
            let rect = parse_bounds(get("bounds"));
            let id = Some(get("resource-id").to_string()).filter(|s| !s.is_empty());
            let node = Node {
                role: role.into(),
                kind: class.to_string(),
                name: match get("content-desc").trim() {
                    "" if editable => hint.to_string(),
                    desc => desc.to_string(),
                },
                text: if secret || shows_hint {
                    String::new()
                } else {
                    get("text").to_string()
                },
                id,
                visible: rect.is_some_and(|r| r.width > 0.0 && r.height > 0.0)
                    && get("visible-to-user") != "false",
                rect,
                enabled: get("enabled") != "false",
                focused: flag("focused"),
                selected: flag("selected"),
                checked: checkable.then(|| flag("checked")),
                clickable,
                editable,
                scrollable,
                secret,
                truncated: None,
                ..Default::default()
            };
            let index = flat.len();
            flat.push(Flat {
                parent: stack.last().copied(),
                node,
            });
            if !empty {
                stack.push(index);
            }
        }
        buf.clear();
    }
    if flat.is_empty() {
        return Err("The uiautomator dump holds no elements.".into());
    }
    // The dump has a node per window root; one screen root above them all.
    let screen = Node {
        role: "window".into(),
        kind: "screen".into(),
        rect: Some(UiRect {
            x: 0.0,
            y: 0.0,
            width,
            height,
        }),
        enabled: true,
        visible: true,
        ..Default::default()
    };
    let mut all = vec![Flat {
        parent: None,
        node: screen,
    }];
    for f in flat {
        all.push(Flat {
            parent: Some(f.parent.map(|p| p + 1).unwrap_or(0)),
            node: f.node,
        });
    }
    let mut tree = Tree::from_flat(all, width, height, density / 160.0, Unit::Dp);
    tree.source = "uiautomator".into();
    tree.clips = true;
    Ok(tree)
}

/// Quotes a word for the device's shell: `adb shell` joins its arguments into one command.
pub fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Text for `input text`: a space is `%s`, and only printable ASCII goes through.
pub fn input_text(text: &str) -> Result<String, String> {
    if let Some(c) = text.chars().find(|c| !(c.is_ascii_graphic() || *c == ' ')) {
        return Err(format!(
            "adb types only plain ASCII: `{c}` cannot be typed. Type the rest, or set the text in the app another way."
        ));
    }
    Ok(sh_quote(&text.replace(' ', "%s")))
}

/// `Night mode: yes` from `cmd uimode night`.
pub fn parse_night(text: &str) -> Option<bool> {
    let v = text.split(':').nth(1)?.trim();
    match v {
        "yes" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

/// The Dart VM service address a debug Flutter app printed to logcat.
pub fn vm_service_in(log: &str) -> Option<String> {
    log.lines().rev().find_map(|l| {
        let at = l
            .find("Dart VM service is listening on ")
            .map(|i| i + "Dart VM service is listening on ".len())
            .or_else(|| {
                l.find("Observatory listening on ")
                    .map(|i| i + "Observatory listening on ".len())
            })?;
        Some(l[at..].split_whitespace().next()?.to_string())
    })
}

/// The adb program with a device.
#[derive(Debug, Clone)]
pub struct Adb {
    pub adb: PathBuf,
    pub serial: String,
}

impl Adb {
    pub async fn run(&self, args: &[&str]) -> Result<Output, String> {
        let mut all = vec!["-s", self.serial.as_str()];
        all.extend_from_slice(args);
        run(&self.adb.to_string_lossy(), &all, SHORT).await
    }

    /// A command on the device's shell; the caller quotes the agent's text.
    pub async fn shell(&self, command: &str) -> Result<String, String> {
        self.run(&["shell", command])
            .await?
            .ok_text(&format!("adb shell {command}"))
    }

    pub async fn prop(&self, name: &str) -> String {
        self.shell(&format!("getprop {name}"))
            .await
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    }
}

pub async fn devices(adb: &Path) -> Result<Vec<Device>, String> {
    let out = run(&adb.to_string_lossy(), &["devices", "-l"], SHORT).await?;
    Ok(parse_devices(&out.ok_text("adb devices")?))
}

pub async fn avds(emulator: &Path) -> Vec<String> {
    run(&emulator.to_string_lossy(), &["-list-avds"], SHORT)
        .await
        .map(|o| {
            o.text()
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("INFO"))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// What to open on Android.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AndroidSpec {
    /// A serial (`emulator-5554`, a USB serial), an AVD name to boot, or none for the only
    /// device connected.
    pub device: Option<String>,
    pub package: Option<String>,
    pub apk: Option<PathBuf>,
    /// An emulator Henia boots runs without a window.
    pub headless: bool,
    pub wait: Duration,
}

pub struct AndroidDriver {
    adb: Adb,
    host: Arc<dyn Host>,
    package: Mutex<Option<String>>,
    model: String,
    os: String,
    virtual_device: bool,
    density: f64,
    /// The emulator Henia booted, stopped on close.
    booted: tokio::sync::Mutex<Option<tokio::process::Child>>,
    /// The app was not running and Henia started it: stopped on close.
    launched: AtomicBool,
    night_before: Mutex<Option<bool>>,
    locale_set: AtomicBool,
    /// The animation scales before Henia stopped them for uiautomator, put back on close.
    animations_before: Mutex<Option<Vec<(String, String)>>>,
    gone: AtomicBool,
}

impl AndroidDriver {
    pub async fn open(host: Arc<dyn Host>, spec: AndroidSpec) -> Result<AndroidDriver, String> {
        let adb_path = find_adb().ok_or(INSTALL)?;
        let list = devices(&adb_path).await?;
        let ready: Vec<&Device> = list.iter().filter(|d| d.state == "device").collect();
        let mut booted = None;
        let serial = match spec.device.as_deref().map(str::trim) {
            Some(d) if list.iter().any(|x| x.serial == d) => {
                let dev = list.iter().find(|x| x.serial == d).ok_or("gone")?;
                if dev.state != "device" {
                    return Err(format!(
                        "{d} is {}: {}",
                        dev.state,
                        if dev.state == "unauthorized" {
                            "accept the USB debugging prompt on the phone."
                        } else {
                            "reconnect it or restart adb."
                        }
                    ));
                }
                d.to_string()
            }
            Some("emulator") | Some("the running emulator") => ready
                .iter()
                .find(|d| d.emulator())
                .map(|d| d.serial.clone())
                .ok_or("No emulator is running: give an AVD name to boot one (app_open list shows them).")?,
            Some(avd) => {
                let emulator = find_emulator().ok_or(
                    "The Android emulator is not installed: add it in Android Studio's SDK Manager.",
                )?;
                // Already running under that name?
                let mut running = None;
                for d in ready.iter().filter(|d| d.emulator()) {
                    let a = Adb {
                        adb: adb_path.clone(),
                        serial: d.serial.clone(),
                    };
                    let name = a.run(&["emu", "avd", "name"]).await.map(|o| o.text()).unwrap_or_default();
                    if name.lines().next().map(str::trim) == Some(avd) {
                        running = Some(d.serial.clone());
                    }
                }
                match running {
                    Some(s) => s,
                    None => {
                        let known = avds(&emulator).await;
                        if !known.iter().any(|a| a == avd) {
                            return Err(format!(
                                "No device or AVD is called `{avd}`. Devices: {}. AVDs: {}.",
                                list.iter().map(|d| d.serial.as_str()).collect::<Vec<_>>().join(", "),
                                known.join(", ")
                            ));
                        }
                        let (child, serial) =
                            boot(&host, &adb_path, &emulator, avd, spec.headless, &list, spec.wait).await?;
                        booted = Some(child);
                        serial
                    }
                }
            }
            None => match ready.as_slice() {
                [one] => one.serial.clone(),
                [] => {
                    return Err("No Android device or emulator is connected: start an emulator (give its AVD name as `device`) or plug in a phone with USB debugging on.".into())
                }
                many => {
                    return Err(format!(
                        "Several devices are connected: give `device`, one of {}.",
                        many.iter().map(|d| d.serial.as_str()).collect::<Vec<_>>().join(", ")
                    ))
                }
            },
        };
        let adb = Adb {
            adb: adb_path,
            serial: serial.clone(),
        };
        let virtual_device = serial.starts_with("emulator-");
        let model = if virtual_device {
            let name = adb
                .run(&["emu", "avd", "name"])
                .await
                .map(|o| {
                    o.text()
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .replace('_', " ")
                })
                .unwrap_or_default();
            if name.is_empty() {
                adb.prop("ro.product.model").await
            } else {
                name
            }
        } else {
            adb.prop("ro.product.model").await
        };
        let release = adb.prop("ro.build.version.release").await;
        let density =
            parse_density(&adb.shell("wm density").await.unwrap_or_default()).unwrap_or(160.0);
        let driver = AndroidDriver {
            adb,
            host,
            package: Mutex::new(None),
            model,
            os: format!("Android {release}"),
            virtual_device,
            density,
            booted: tokio::sync::Mutex::new(booted),
            launched: AtomicBool::new(false),
            night_before: Mutex::new(None),
            locale_set: AtomicBool::new(false),
            animations_before: Mutex::new(None),
            gone: AtomicBool::new(false),
        };
        let mut package = spec.package.clone();
        if let Some(apk) = &spec.apk {
            package = Some(driver.install(apk, package.as_deref()).await?);
        }
        if let Some(pkg) = package {
            if !pkg
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')
            {
                return Err(format!("`{pkg}` is not an Android package name."));
            }
            let installed = driver.adb.shell(&format!("pm path {pkg}")).await;
            if installed.map(|s| s.trim().is_empty()).unwrap_or(true) {
                driver.close().await;
                return Err(format!(
                    "{pkg} is not installed on {serial}: build and install it, or give `apk`."
                ));
            }
            *driver.package.lock().map_err(|e| e.to_string())? = Some(pkg.clone());
            let running = driver.pid(&pkg).await.is_some();
            driver.launch(&pkg).await?;
            driver.launched.store(!running, Ordering::Relaxed);
        }
        Ok(driver)
    }

    async fn install(&self, apk: &Path, package: Option<&str>) -> Result<String, String> {
        let before = self.packages().await;
        let out = run(
            &self.adb.adb.to_string_lossy(),
            &[
                "-s",
                &self.adb.serial,
                "install",
                "-r",
                &apk.to_string_lossy(),
            ],
            Duration::from_secs(300),
        )
        .await?;
        out.ok_text("adb install")?;
        if let Some(p) = package {
            return Ok(p.to_string());
        }
        let after = self.packages().await;
        let new: Vec<&String> = after.iter().filter(|p| !before.contains(p)).collect();
        match new.as_slice() {
            [one] => Ok((*one).clone()),
            _ => Err("The APK is installed; give its `package` too: Henia cannot tell it from a reinstall.".into()),
        }
    }

    async fn packages(&self) -> Vec<String> {
        self.adb
            .shell("pm list packages")
            .await
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().strip_prefix("package:").map(str::to_string))
            .collect()
    }

    async fn pid(&self, package: &str) -> Option<String> {
        self.adb
            .shell(&format!("pidof {package}"))
            .await
            .ok()
            .and_then(|s| s.split_whitespace().next().map(str::to_string))
    }

    async fn launch(&self, package: &str) -> Result<(), String> {
        let resolved = self
            .adb
            .shell(&format!(
                "cmd package resolve-activity --brief -c android.intent.category.LAUNCHER {package}"
            ))
            .await?;
        let component = resolved
            .lines()
            .map(str::trim)
            .rfind(|l| l.contains('/'))
            .ok_or_else(|| format!("{package} has no activity to launch."))?
            .to_string();
        self.adb
            .shell(&format!("am start -W -n {}", sh_quote(&component)))
            .await?;
        Ok(())
    }

    fn package(&self) -> Option<String> {
        self.package.lock().ok().and_then(|p| p.clone())
    }

    async fn dump(&self) -> Result<String, String> {
        let path = "/data/local/tmp/henia-ui.xml";
        let mut last = String::new();
        for attempt in 0..6 {
            match self.adb.shell(&format!("uiautomator dump {path}")).await {
                Ok(said) if said.contains("dumped") => {
                    let out = self.adb.run(&["exec-out", "cat", path]).await?;
                    return out.ok_text("Reading the dump");
                }
                Ok(said) => last = said,
                Err(e) => last = e,
            }
            // "could not get idle state": the screen never stops moving (a spinner, a
            // shimmer). As Espresso does, the animations are stopped until the app closes.
            if attempt == 1 && last.contains("idle state") {
                self.stop_animations().await;
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
        }
        Err(if last.contains("idle state") {
            "uiautomator could not read the screen: it never stops moving, even with the animations off (a value that keeps changing). Act by the coordinates of the shot.".to_string()
        } else {
            format!("uiautomator could not read the screen: {}", last.trim())
        })
    }

    const ANIMATIONS: [&'static str; 3] = [
        "animator_duration_scale",
        "transition_animation_scale",
        "window_animation_scale",
    ];

    /// Sets the three animation scales to 0, keeping what they were.
    async fn stop_animations(&self) {
        if self
            .animations_before
            .lock()
            .map(|b| b.is_some())
            .unwrap_or(true)
        {
            return;
        }
        let mut before = Vec::new();
        for key in Self::ANIMATIONS {
            let value = self
                .adb
                .shell(&format!("settings get global {key}"))
                .await
                .map(|v| v.trim().to_string())
                .unwrap_or_default();
            before.push((key.to_string(), value));
            let _ = self
                .adb
                .shell(&format!("settings put global {key} 0"))
                .await;
        }
        if let Ok(mut b) = self.animations_before.lock() {
            *b = Some(before);
        }
    }

    /// Puts the animation scales back as they were.
    async fn restore_animations(&self) {
        let before = self
            .animations_before
            .lock()
            .ok()
            .and_then(|mut b| b.take());
        for (key, value) in before.into_iter().flatten() {
            let ok = !value.is_empty()
                && value != "null"
                && value.chars().all(|c| c.is_ascii_digit() || c == '.');
            let command = if ok {
                format!("settings put global {key} {value}")
            } else {
                format!("settings delete global {key}")
            };
            let _ = self.adb.shell(&command).await;
        }
    }

    async fn screen_size(&self) -> (f64, f64) {
        let said = self.adb.shell("wm size").await.unwrap_or_default();
        let pick = |key: &str| {
            said.lines()
                .find_map(|l| l.trim().strip_prefix(key))
                .and_then(|v| v.trim().split_once('x'))
                .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
        };
        pick("Override size:")
            .or_else(|| pick("Physical size:"))
            .unwrap_or((1080.0, 1920.0))
    }

    async fn night(&self) -> Option<bool> {
        parse_night(&self.adb.shell("cmd uimode night").await.ok()?)
    }

    async fn swipe(&self, x: f64, y: f64, x2: f64, y2: f64, ms: u64) -> Result<(), String> {
        self.adb
            .shell(&format!(
                "input swipe {} {} {} {} {}",
                x.round(),
                y.round(),
                x2.round(),
                y2.round(),
                ms.clamp(10, 10_000)
            ))
            .await
            .map(|_| ())
    }

    /// The Dart VM service of a debug Flutter app, forwarded to a port of this computer.
    pub async fn flutter_service(&self) -> Option<String> {
        let pkg = self.package()?;
        let pid = self.pid(&pkg).await?;
        let log = self
            .adb
            .shell(&format!("logcat -d --pid={pid}"))
            .await
            .ok()?;
        let device_url = vm_service_in(&log)?;
        let rest = device_url.strip_prefix("http://127.0.0.1:")?;
        let (port, path) = rest.split_once('/').unwrap_or((rest, ""));
        let out = self
            .adb
            .run(&["forward", "tcp:0", &format!("tcp:{port}")])
            .await
            .ok()?;
        let local = out.text().trim().parse::<u16>().ok()?;
        Some(format!("http://127.0.0.1:{local}/{path}"))
    }

    pub fn adb(&self) -> &Adb {
        &self.adb
    }
}

/// Boots an AVD on a free console port and waits until Android has started.
async fn boot(
    host: &Arc<dyn Host>,
    adb: &Path,
    emulator: &Path,
    avd: &str,
    headless: bool,
    known: &[Device],
    wait: Duration,
) -> Result<(tokio::process::Child, String), String> {
    let port = (5554..5682)
        .step_by(2)
        .find(|p| !known.iter().any(|d| d.serial == format!("emulator-{p}")))
        .ok_or("No free emulator port.")?;
    let mut cmd = tokio::process::Command::new(emulator);
    cmd.args([
        "-avd",
        avd,
        "-port",
        &port.to_string(),
        "-no-snapshot-save",
        "-no-boot-anim",
    ]);
    if headless {
        cmd.arg("-no-window");
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = host
        .spawn(&mut cmd, "Android emulator")
        .map_err(|e| format!("Cannot start the emulator: {e}"))?;
    let serial = format!("emulator-{port}");
    let a = Adb {
        adb: adb.to_path_buf(),
        serial: serial.clone(),
    };
    let deadline = tokio::time::Instant::now() + wait.max(Duration::from_secs(60));
    loop {
        if a.prop("sys.boot_completed").await == "1" {
            return Ok((child, serial));
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "The emulator {avd} stopped while starting ({status})."
            ));
        }
        if tokio::time::Instant::now() >= deadline {
            let _ = a.run(&["emu", "kill"]).await;
            if let Some(pid) = child.id() {
                host.stop_tree(pid).await;
            }
            let _ = child.kill().await;
            return Err(format!(
                "The emulator {avd} did not finish starting within {} s.",
                wait.as_secs()
            ));
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[async_trait]
impl Driver for AndroidDriver {
    fn target(&self) -> AppTarget {
        AppTarget {
            platform: AppPlatform::Android,
            device: Some(self.model.clone()).filter(|m| !m.is_empty()),
            virtual_device: self.virtual_device,
            os: Some(self.os.clone()),
            app: self.package(),
            flutter: false,
        }
    }

    fn alive(&self) -> bool {
        !self.gone.load(Ordering::Relaxed)
    }

    async fn location(&self) -> Result<(String, String), String> {
        let said = self.adb.shell("dumpsys window").await;
        let said = match said {
            Ok(s) => s,
            Err(e) => {
                self.gone.store(true, Ordering::Relaxed);
                return Err(format!("The device is gone: {e}"));
            }
        };
        let (pkg, activity) = parse_focus(&said).unwrap_or_default();
        let title = activity.rsplit('.').next().unwrap_or_default().to_string();
        Ok((format!("android://{pkg}/{activity}"), title))
    }

    async fn apply(&self, view: &View) -> Result<Applied, String> {
        let mut notes = Vec::new();
        let (w, h) = self.screen_size().await;
        if view.sized {
            notes.push(format!(
                "A phone keeps its screen ({w:.0}x{h:.0} pixels): for another size, open another emulator."
            ));
        }
        let mut theme = match self.night().await {
            Some(true) => AppTheme::Dark,
            _ => AppTheme::Light,
        };
        if view.themed && theme != view.theme {
            let before = self.night().await;
            let want = if view.theme == AppTheme::Dark {
                "yes"
            } else {
                "no"
            };
            self.adb.shell(&format!("cmd uimode night {want}")).await?;
            if let Ok(mut b) = self.night_before.lock() {
                if b.is_none() {
                    *b = Some(before.unwrap_or(false));
                }
            }
            tokio::time::sleep(Duration::from_millis(800)).await;
            theme = view.theme;
        }
        let mut locale = None;
        if let (Some(tag), Some(pkg)) = (&view.locale, self.package()) {
            let tag_ok = tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if tag_ok {
                match self
                    .adb
                    .shell(&format!(
                        "cmd locale set-app-locales {pkg} --user current --locales {tag}"
                    ))
                    .await
                {
                    Ok(_) => {
                        self.locale_set.store(true, Ordering::Relaxed);
                        locale = Some(tag.clone());
                    }
                    Err(e) => notes.push(format!(
                        "The app's language could not be set (Android 13 or later sets it per app): {e}"
                    )),
                }
            }
        } else if view.locale.is_some() {
            notes.push("A language is set per app: open a package first.".into());
        }
        Ok(Applied {
            width: w as u32,
            height: h as u32,
            theme,
            locale,
            notes,
        })
    }

    /// The screen once it settles: two captures in a row the same (a splash screen or an
    /// animation that ends), at most four. A blinking cursor never settles: the last one.
    async fn shot(&self) -> Result<Shot, String> {
        let mut last: Option<Vec<u8>> = None;
        for _ in 0..4 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let out = self.adb.run(&["exec-out", "screencap", "-p"]).await?;
            if !out.ok {
                return Err(format!("screencap failed: {}", out.stderr.trim()));
            }
            if last.as_deref() == Some(out.stdout.as_slice()) {
                break;
            }
            last = Some(out.stdout);
        }
        Shot::from_png(last.unwrap_or_default())
    }

    async fn tree(&self) -> Result<Tree, String> {
        let xml = self.dump().await?;
        let (w, h) = self.screen_size().await;
        convert(&xml, w, h, self.density)
    }

    async fn act(&self, action: Action) -> Result<Option<String>, String> {
        match action {
            Action::Tap { x, y, .. } => {
                self.adb
                    .shell(&format!("input tap {} {}", x.round(), y.round()))
                    .await?;
            }
            Action::LongPress { x, y, ms } => self.swipe(x, y, x, y, ms.max(600)).await?,
            Action::Type { text } => {
                for (i, line) in text.split('\n').enumerate() {
                    if i > 0 {
                        self.adb.shell("input keyevent 66").await?;
                    }
                    if !line.is_empty() {
                        self.adb
                            .shell(&format!("input text {}", input_text(line)?))
                            .await?;
                    }
                }
            }
            Action::Key { key } => {
                let combo = keys::parse(&key)?;
                let code = keys::android_keycode(combo.key);
                if combo.mods.is_empty() {
                    self.adb.shell(&format!("input keyevent {code}")).await?;
                } else {
                    let mut codes: Vec<String> = combo
                        .mods
                        .iter()
                        .map(|m| keys::android_mod(*m).to_string())
                        .collect();
                    codes.push(code.to_string());
                    self.adb
                        .shell(&format!("input keycombination {}", codes.join(" ")))
                        .await?;
                }
            }
            Action::Scroll { x, y, delta } => {
                let (_, h) = self.screen_size().await;
                let to = (y - delta).clamp(1.0, h - 1.0);
                self.swipe(x, y, x, to, 300).await?;
            }
            Action::Swipe { x, y, x2, y2, ms } => self.swipe(x, y, x2, y2, ms).await?,
            Action::Back => {
                self.adb.shell("input keyevent 4").await?;
            }
            Action::Home => {
                self.adb.shell("input keyevent 3").await?;
            }
            Action::Reload => {
                return Err("An Android app has no reload: stop and launch it.".into())
            }
            Action::Navigate { url } => {
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    return Err("Only http and https addresses open on the device.".into());
                }
                self.adb
                    .shell(&format!(
                        "am start -a android.intent.action.VIEW -d {}",
                        sh_quote(&url)
                    ))
                    .await?;
            }
            Action::WaitFor {
                selector,
                timeout_ms,
            } => {
                let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
                loop {
                    if let Ok(tree) = self.tree().await {
                        if tree.find(&selector).is_ok_and(|i| tree.shown(i)) {
                            return Ok(None);
                        }
                    }
                    if tokio::time::Instant::now() >= deadline {
                        return Err(format!("`{selector}` did not show within {timeout_ms} ms."));
                    }
                    tokio::time::sleep(Duration::from_millis(400)).await;
                }
            }
            Action::Launch => {
                let pkg = self
                    .package()
                    .ok_or("Open a package first: app_open with `package`.")?;
                self.launch(&pkg).await?;
            }
            Action::Stop => {
                let pkg = self.package().ok_or("No package is open.")?;
                self.adb.shell(&format!("am force-stop {pkg}")).await?;
            }
        }
        Ok(None)
    }

    async fn focus_is_secret(&self) -> Result<bool, String> {
        let tree = self.tree().await?;
        Ok(tree.nodes.iter().any(|n| n.focused && n.secret))
    }

    async fn logs(&self, lines: usize) -> Result<Logs, String> {
        let lines = lines.clamp(1, 2000);
        let text = match self.package() {
            Some(pkg) => {
                let pid = self
                    .pid(&pkg)
                    .await
                    .ok_or_else(|| format!("{pkg} is not running."))?;
                self.adb
                    .shell(&format!("logcat -d -v time --pid={pid} -t {lines}"))
                    .await?
            }
            None => {
                self.adb
                    .shell(&format!("logcat -d -v time -t {lines}"))
                    .await?
            }
        };
        Ok(Logs {
            lines: text.lines().map(str::to_string).collect(),
            source: "logcat".into(),
        })
    }

    async fn close(&self) {
        self.restore_animations().await;
        let night = self.night_before.lock().ok().and_then(|mut b| b.take());
        if let Some(night) = night {
            let _ = self
                .adb
                .shell(&format!(
                    "cmd uimode night {}",
                    if night { "yes" } else { "no" }
                ))
                .await;
        }
        if let Some(pkg) = self.package() {
            if self.locale_set.swap(false, Ordering::Relaxed) {
                let _ = self
                    .adb
                    .shell(&format!(
                        "cmd locale set-app-locales {pkg} --user current --locales \"\""
                    ))
                    .await;
            }
            if self.launched.swap(false, Ordering::Relaxed) {
                let _ = self.adb.shell(&format!("am force-stop {pkg}")).await;
            }
        }
        if let Some(mut child) = self.booted.lock().await.take() {
            // Powered off, not killed: what was put back (night mode, locale) is written to
            // the AVD's data before it stops.
            let off = self.adb.shell("sleep 2; sync; reboot -p").await.is_ok();
            if !off
                || tokio::time::timeout(Duration::from_secs(40), child.wait())
                    .await
                    .is_err()
            {
                let _ = self.adb.run(&["emu", "kill"]).await;
            }
            if tokio::time::timeout(Duration::from_secs(15), child.wait())
                .await
                .is_err()
            {
                if let Some(pid) = child.id() {
                    self.host.stop_tree(pid).await;
                }
                let _ = child.kill().await;
            }
        }
        self.gone.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adb_outputs_parse() {
        let devices = parse_devices(
            "* daemon started successfully\nList of devices attached\nemulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1\n0A021FDD4003BW         unauthorized usb:1-1 transport_id:2\n\n",
        );
        assert_eq!(devices.len(), 2);
        assert!(devices[0].emulator());
        assert_eq!(devices[0].model.as_deref(), Some("sdk gphone64 x86 64"));
        assert_eq!(devices[1].state, "unauthorized");
        assert_eq!(parse_density("Physical density: 420\n"), Some(420.0));
        assert_eq!(
            parse_density("Physical density: 420\nOverride density: 360\n"),
            Some(360.0)
        );
        assert_eq!(
            parse_focus("  mCurrentFocus=Window{4c5d u0 com.android.settings/com.android.settings.Settings}\n"),
            Some(("com.android.settings".into(), "com.android.settings.Settings".into()))
        );
        assert_eq!(
            parse_focus("mCurrentFocus=Window{1 u0 com.example.app/.MainActivity}"),
            Some((
                "com.example.app".into(),
                "com.example.app.MainActivity".into()
            ))
        );
        assert_eq!(parse_night("Night mode: yes\n"), Some(true));
        assert_eq!(parse_night("Night mode: auto"), None);
        assert_eq!(
            parse_bounds("[0,63][1080,210]"),
            Some(UiRect {
                x: 0.0,
                y: 63.0,
                width: 1080.0,
                height: 147.0
            })
        );
        assert_eq!(
            vm_service_in("I/flutter ( 4242): The Dart VM service is listening on http://127.0.0.1:41234/abcDEF=/\n"),
            Some("http://127.0.0.1:41234/abcDEF=/".into())
        );
    }

    #[test]
    fn text_for_the_device_shell_is_quoted() {
        assert_eq!(sh_quote("a'b; rm -rf /"), "'a'\\''b; rm -rf /'");
        assert_eq!(input_text("hi there").unwrap(), "'hi%sthere'");
        assert_eq!(input_text("$(reboot)").unwrap(), "'$(reboot)'");
        assert!(input_text("привет").is_err());
    }

    #[test]
    fn a_uiautomator_dump_converts() {
        let xml = include_str!("../tests/fixtures/uiautomator-settings.xml");
        let tree = convert(xml, 1080.0, 2400.0, 420.0).unwrap();
        assert_eq!(tree.source, "uiautomator");
        assert_eq!(tree.unit, Unit::Dp);
        assert!((tree.scale - 2.625).abs() < 1e-9);
        assert_eq!(tree.nodes[0].kind, "screen");
        let search = tree
            .find("id=com.android.settings:id/search_action_bar")
            .unwrap();
        assert!(tree.nodes[search].clickable);
        let net = tree.find("text \"Network & internet\"").unwrap();
        assert_eq!(tree.nodes[net].role, "text");
        let list = tree
            .find("id=com.android.settings:id/recycler_view")
            .unwrap();
        assert!(tree.nodes[list].scrollable);
        assert_eq!(tree.nodes[list].role, "list");
        let toggle = tree.find("switch").unwrap();
        assert_eq!(tree.nodes[toggle].checked, Some(true));
        let pw = tree.find("id=com.example:id/pin").unwrap();
        assert!(tree.nodes[pw].secret && tree.nodes[pw].editable);
        assert_eq!(tree.nodes[pw].text, "");
        // An empty field: its hint is its label, not its value.
        let phone = tree.find("textbox \"Phone Number\"").unwrap();
        assert_eq!(tree.nodes[phone].text, "");
        let outline = tree.outline(None, 250);
        assert!(outline.contains("text \"Network & internet\""), "{outline}");
        assert!(outline.contains("[scrolls]"), "{outline}");
    }
}
