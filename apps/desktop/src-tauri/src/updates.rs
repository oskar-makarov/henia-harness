//! Updates: checked a little after start and then every hour, downloaded by themselves in
//! the background with resume, verified against the signing key before anything else, and
//! applied only when the user agrees.
//!
//! A verified package is recorded in `data/updates/pending.json`. The user applies it with
//! Restart and update, or, after quitting Henia with it still waiting, the next start applies
//! it before the window opens.
//!
//! An installed Windows build runs the verified installer itself, so no network is needed;
//! installed macOS and Linux builds hand the package to Tauri's updater. The portable build
//! (an exe next to a `data` folder) swaps its own exe: the new one is placed beside the
//! running one and the two are switched with renames, so a cut at any step leaves a working
//! exe in place.

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

/// The update server. A build for a local test server sets `HENIA_UPDATE_BASE` at compile time.
pub const BASE_URL: &str = match option_env!("HENIA_UPDATE_BASE") {
    Some(url) => url,
    None => "https://updates.henia.site",
};

/// The public half of the release signing key. A test build sets `HENIA_UPDATE_PUBKEY` at
/// compile time; nothing at run time can change it.
pub const PUBKEY: &str = match option_env!("HENIA_UPDATE_PUBKEY") {
    Some(key) => key,
    None => "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE2QjY5ODg4NDMyNUNENzMKUldSenpTVkRpSmkycHNGNG1MY1VoLzVDUEVnN0s5eGxwTmRRMHZEbTE4VzYrOUVHMzZlb21EdU8K",
};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    Stable,
    Beta,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct UpdateSettings {
    pub channel: Channel,
    pub auto: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            channel: Channel::Stable,
            auto: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The server could not be reached or answered oddly: shown quietly, retried later.
    Network,
    /// The package does not match its signature, size or checksum: it was deleted.
    Signature,
    /// The portable exe sits in a folder Henia cannot write to.
    NotWritable,
    Install,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Idle,
    Checking,
    UpToDate,
    Downloading {
        version: String,
        received: u64,
        total: Option<u64>,
    },
    Ready {
        version: String,
        notes: String,
        pub_date: Option<String>,
    },
    Error {
        kind: ErrorKind,
        message: String,
        /// Where to download the build by hand, when Henia cannot apply it itself.
        manual_url: Option<String>,
    },
}

/// What the UI shows about updates.
#[derive(Clone, Serialize)]
pub struct View {
    pub status: Status,
    pub current: String,
    pub channel: Channel,
    pub auto: bool,
    /// Unix time in milliseconds.
    pub last_check: Option<u64>,
    pub portable: bool,
    /// The verified update that waits, whatever the last check said: the sidebar item stays
    /// through later checks and errors until the update is installed.
    pub ready: Option<Ready>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Ready {
    pub version: String,
    pub notes: String,
    pub pub_date: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    version: String,
    #[serde(default)]
    notes: String,
    pub_date: Option<String>,
    platforms: HashMap<String, Asset>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Asset {
    pub url: String,
    signature: String,
    size: Option<u64>,
    sha256: Option<String>,
}

/// A verified package waiting for the user.
struct Package {
    version: String,
    file: PathBuf,
    asset: Asset,
    notes: String,
    pub_date: Option<String>,
}

/// `pending.json`: the package that waits, so that it outlives a restart.
#[derive(Serialize, Deserialize)]
struct Pending {
    version: String,
    /// A plain file name in the updates folder.
    file: String,
    asset: Asset,
    #[serde(default)]
    notes: String,
    pub_date: Option<String>,
}

/// How the update takes over once it is applied.
pub enum Handover {
    /// The new Henia or its installer runs: this process only has to end.
    Spawned,
    /// Tauri installed it in place: Henia restarts. macOS and Linux only.
    #[cfg_attr(windows, allow(dead_code))]
    Restart,
}

/// The platform key of the manifests, such as `windows-x86_64`.
pub fn platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    format!("{os}-{}", std::env::consts::ARCH)
}

/// The first check runs 30 to 60 seconds after start.
pub fn first_delay(seed: u64) -> Duration {
    Duration::from_secs(30 + seed % 31)
}

/// Later checks run every hour, a few minutes apart from other copies of Henia.
pub fn next_delay(seed: u64) -> Duration {
    Duration::from_secs(3600 + seed % 300)
}

pub struct Updater {
    base: String,
    pubkey: String,
    current: semver::Version,
    pub portable: bool,
    /// `data/updates`.
    pub dir: PathBuf,
    settings_file: PathBuf,
    client: reqwest::Client,
    status: Mutex<Status>,
    settings: Mutex<UpdateSettings>,
    last_check: Mutex<Option<u64>>,
    package: Mutex<Option<Package>>,
    on_change: Box<dyn Fn(View) + Send + Sync>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

fn network(message: impl Into<String>) -> Status {
    Status::Error {
        kind: ErrorKind::Network,
        message: message.into(),
        manual_url: None,
    }
}

impl Updater {
    pub fn new(
        base: &str,
        pubkey: &str,
        current: &str,
        portable: bool,
        data: &Path,
        on_change: Box<dyn Fn(View) + Send + Sync>,
    ) -> Arc<Self> {
        let settings_file = data.join("updates.json");
        let settings = std::fs::read_to_string(&settings_file)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        let updater = Arc::new(Self {
            base: base.trim_end_matches('/').to_string(),
            pubkey: pubkey.to_string(),
            current: semver::Version::parse(current).unwrap_or(semver::Version::new(0, 0, 0)),
            portable,
            dir: data.join("updates"),
            settings_file,
            client: reqwest::Client::builder()
                .connect_timeout(Duration::from_secs(15))
                .build()
                .unwrap_or_default(),
            status: Mutex::new(Status::Idle),
            settings: Mutex::new(settings),
            last_check: Mutex::new(None),
            package: Mutex::new(None),
            on_change,
        });
        updater.restore();
        updater
    }

    fn pending_file(&self) -> PathBuf {
        self.dir.join("pending.json")
    }

    /// Takes back the package a previous run left waiting, verified again. One that is not
    /// newer than this version, or no longer matches its signature, is dropped.
    fn restore(&self) {
        let path = self.pending_file();
        let Some(pending) = std::fs::read_to_string(&path)
            .ok()
            .and_then(|json| serde_json::from_str::<Pending>(&json).ok())
        else {
            return;
        };
        let newer = semver::Version::parse(&pending.version).is_ok_and(|v| v > self.current);
        let plain = file_name(&pending.file).as_deref() == Some(pending.file.as_str());
        let file = self.dir.join(&pending.file);
        let verified = newer
            && plain
            && std::fs::read(&file).is_ok_and(|bytes| {
                verify_package(&bytes, &pending.asset, &self.pubkey, &pending.version).is_ok()
            });
        if !verified {
            let _ = std::fs::remove_file(&path);
            if plain {
                let _ = std::fs::remove_file(&file);
            }
            return;
        }
        *lock(&self.status) = Status::Ready {
            version: pending.version.clone(),
            notes: pending.notes.clone(),
            pub_date: pending.pub_date.clone(),
        };
        *lock(&self.package) = Some(Package {
            version: pending.version,
            file,
            asset: pending.asset,
            notes: pending.notes,
            pub_date: pending.pub_date,
        });
    }

    /// Whether a verified package waits to be applied.
    pub fn has_pending(&self) -> bool {
        lock(&self.package).is_some()
    }

    pub fn view(&self) -> View {
        let settings = lock(&self.settings).clone();
        let ready = lock(&self.package).as_ref().map(|p| Ready {
            version: p.version.clone(),
            notes: p.notes.clone(),
            pub_date: p.pub_date.clone(),
        });
        View {
            ready,
            status: lock(&self.status).clone(),
            current: self.current.to_string(),
            channel: settings.channel,
            auto: settings.auto,
            last_check: *lock(&self.last_check),
            portable: self.portable,
        }
    }

    fn set(&self, status: Status) {
        *lock(&self.status) = status;
        (self.on_change)(self.view());
    }

    pub fn settings(&self) -> UpdateSettings {
        lock(&self.settings).clone()
    }

    pub fn set_settings(&self, settings: UpdateSettings) {
        if let Ok(json) = serde_json::to_string(&settings) {
            let _ = std::fs::write(&self.settings_file, json);
        }
        let channel_changed = lock(&self.settings).channel != settings.channel;
        *lock(&self.settings) = settings;
        if channel_changed {
            // A package of the other channel stays on disk but is no longer offered, nor
            // applied at the next start.
            *lock(&self.package) = None;
            let _ = std::fs::remove_file(self.pending_file());
            self.set(Status::Idle);
        } else {
            (self.on_change)(self.view());
        }
    }

    pub fn manifest_url(&self) -> String {
        let channel = match lock(&self.settings).channel {
            Channel::Stable => "stable",
            Channel::Beta => "beta",
        };
        let kind = if self.portable { "portable" } else { "latest" };
        format!("{}/v1/{channel}/{kind}.json", self.base)
    }

    /// Checks for a newer version and, when there is one, downloads and verifies it. Never
    /// installs anything. A check while one runs or downloads returns the current status.
    pub async fn check(&self) -> Status {
        {
            let mut status = lock(&self.status);
            if matches!(*status, Status::Checking | Status::Downloading { .. }) {
                return status.clone();
            }
            *status = Status::Checking;
        }
        (self.on_change)(self.view());
        let result = self.run_check().await;
        *lock(&self.last_check) = Some(now_ms());
        self.set(result.clone());
        result
    }

    async fn run_check(&self) -> Status {
        let response = match self.client.get(self.manifest_url()).send().await {
            Ok(r) => r,
            Err(e) => return network(format!("The update server could not be reached: {e}")),
        };
        // No release on this channel yet.
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Status::UpToDate;
        }
        if !response.status().is_success() {
            return network(format!("The update server answered {}.", response.status()));
        }
        let Ok(manifest) = response.json::<Manifest>().await else {
            return network("The update server sent a manifest Henia cannot read.");
        };
        let Ok(version) = semver::Version::parse(manifest.version.trim_start_matches('v')) else {
            return network("The update server announced an invalid version.");
        };
        // Same version or older: nothing to do. Henia never goes back to an older version.
        if version <= self.current {
            return Status::UpToDate;
        }
        let Some(asset) = manifest.platforms.get(&platform()).cloned() else {
            return Status::UpToDate;
        };
        let ready = lock(&self.package)
            .as_ref()
            .is_some_and(|p| p.version == version.to_string());
        if ready {
            return Status::Ready {
                version: version.to_string(),
                notes: manifest.notes,
                pub_date: manifest.pub_date,
            };
        }
        match self.download(&version.to_string(), &asset).await {
            Ok(file) => {
                let pending = Pending {
                    version: version.to_string(),
                    file: file_name(&asset.url).unwrap_or_default(),
                    asset: asset.clone(),
                    notes: manifest.notes.clone(),
                    pub_date: manifest.pub_date.clone(),
                };
                if let Ok(json) = serde_json::to_string(&pending) {
                    let _ = std::fs::write(self.pending_file(), json);
                }
                *lock(&self.package) = Some(Package {
                    version: version.to_string(),
                    file,
                    asset,
                    notes: manifest.notes.clone(),
                    pub_date: manifest.pub_date.clone(),
                });
                Status::Ready {
                    version: version.to_string(),
                    notes: manifest.notes,
                    pub_date: manifest.pub_date,
                }
            }
            Err(status) => status,
        }
    }

    /// Downloads into `data/updates`, resuming a cut download, then verifies the file.
    async fn download(&self, version: &str, asset: &Asset) -> Result<PathBuf, Status> {
        let name =
            file_name(&asset.url).ok_or_else(|| network("The update file has an invalid name."))?;
        std::fs::create_dir_all(&self.dir)
            .map_err(|e| network(format!("Henia cannot write its updates folder: {e}")))?;
        let file = self.dir.join(&name);
        if !file.exists() {
            let part = self.dir.join(format!("{name}.part"));
            let offset = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            let mut request = self.client.get(&asset.url);
            if offset > 0 {
                request = request.header(reqwest::header::RANGE, format!("bytes={offset}-"));
            }
            let response = request
                .send()
                .await
                .map_err(|e| network(format!("The update could not be downloaded: {e}")))?;
            let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
            let complete = response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE;
            if !complete && !response.status().is_success() {
                return Err(network(format!(
                    "The update server answered {}.",
                    response.status()
                )));
            }
            if !complete {
                let mut received = if resumed { offset } else { 0 };
                let total = response
                    .content_length()
                    .map(|n| n + received)
                    .or(asset.size);
                let mut out = tokio::fs::OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(resumed)
                    .truncate(!resumed)
                    .open(&part)
                    .await
                    .map_err(|e| network(format!("Henia cannot write the update: {e}")))?;
                let mut stream = response.bytes_stream();
                let mut reported = 0;
                self.set(Status::Downloading {
                    version: version.into(),
                    received,
                    total,
                });
                while let Some(chunk) = stream.next().await {
                    // A cut keeps the part file: the next check resumes from there.
                    let chunk = chunk.map_err(|e| network(format!("The download was cut: {e}")))?;
                    out.write_all(&chunk)
                        .await
                        .map_err(|e| network(format!("Henia cannot write the update: {e}")))?;
                    received += chunk.len() as u64;
                    if received - reported >= 256 * 1024 {
                        reported = received;
                        self.set(Status::Downloading {
                            version: version.into(),
                            received,
                            total,
                        });
                    }
                }
                out.flush().await.map_err(|e| network(e.to_string()))?;
            }
            std::fs::rename(&part, &file)
                .map_err(|e| network(format!("Henia cannot finish the download: {e}")))?;
        }
        let bytes = std::fs::read(&file).map_err(|e| network(e.to_string()))?;
        if let Err(message) = verify_package(&bytes, asset, &self.pubkey, version) {
            let _ = std::fs::remove_file(&file);
            return Err(Status::Error {
                kind: ErrorKind::Signature,
                message,
                manual_url: None,
            });
        }
        Ok(file)
    }

    /// The verified package, read again and checked again right before it is applied.
    pub fn ready_package(&self) -> Result<(String, PathBuf, Vec<u8>, Asset), String> {
        let package = lock(&self.package);
        let p = package.as_ref().ok_or("No update is ready.")?;
        let bytes = std::fs::read(&p.file).map_err(|e| e.to_string())?;
        verify_package(&bytes, &p.asset, &self.pubkey, &p.version)?;
        Ok((p.version.clone(), p.file.clone(), bytes, p.asset.clone()))
    }

    pub fn fail(&self, kind: ErrorKind, message: String, manual_url: Option<String>) {
        self.set(Status::Error {
            kind,
            message,
            manual_url,
        });
    }

    /// Marks the downloads as applied: the next start clears the updates folder.
    pub fn mark_applied(&self) {
        let _ = std::fs::write(self.dir.join("applied"), self.current.to_string());
    }
}

/// The last part of a download address, if it is a plain file name.
fn file_name(url: &str) -> Option<String> {
    let name = url.split('?').next()?.rsplit('/').next()?;
    let ok = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    ok.then(|| name.to_string())
}

/// Size, checksum and signature of a package. The signature must name the announced version:
/// the manifest itself is not signed, so this is what stops it from pairing a new version
/// number with an older signed build.
pub fn verify_package(
    bytes: &[u8],
    asset: &Asset,
    pubkey: &str,
    version: &str,
) -> Result<(), String> {
    if asset.size.is_some_and(|size| size != bytes.len() as u64) {
        return Err("The downloaded update has the wrong size, so it was deleted. Henia keeps running on the current version.".into());
    }
    if let Some(expected) = &asset.sha256 {
        let actual = format!("{:x}", Sha256::digest(bytes));
        if !actual.eq_ignore_ascii_case(expected) {
            return Err("The downloaded update does not match its checksum, so it was deleted. Henia keeps running on the current version.".into());
        }
    }
    verify_signature(bytes, &asset.signature, pubkey, version)
        .map_err(|e| format!("The downloaded update is not signed by the Henia release key ({e}), so it was deleted. Henia keeps running on the current version."))
}

fn base64_text(value: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

/// The same check as Tauri's updater: minisign over the bytes, then the version in the
/// signed comment, which only counts once the signature over it holds.
pub fn verify_signature(
    data: &[u8],
    signature: &str,
    pubkey: &str,
    version: &str,
) -> Result<(), String> {
    let key = PublicKey::decode(&base64_text(pubkey)?).map_err(|e| e.to_string())?;
    let sig = Signature::decode(&base64_text(signature)?).map_err(|e| e.to_string())?;
    key.verify(data, &sig, true).map_err(|e| e.to_string())?;
    let signed = sig
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"));
    match signed {
        Some(v) if v.trim_start_matches('v') == version.trim_start_matches('v') => Ok(()),
        Some(v) => Err(format!("signed for {v}, announced as {version}")),
        None => Err("the signature names no version".into()),
    }
}

/// Whether a file can be created in this folder.
pub fn writable(dir: &Path) -> bool {
    let probe = dir.join(".henia-write-test");
    let ok = std::fs::File::create(&probe)
        .and_then(|mut f| f.write_all(b"ok"))
        .is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// Where the replaced exe waits until the next start removes it.
pub fn old_exe(exe: &Path) -> PathBuf {
    exe.with_extension("old")
}

/// Puts `new` in place of the running `exe`. The new file is copied in full beside the exe
/// first; only then do two renames switch them, and a failure puts the old exe back.
pub fn swap_exe(exe: &Path, new: &Path) -> std::io::Result<()> {
    let staged = exe.with_extension("new");
    let old = old_exe(exe);
    let _ = std::fs::remove_file(&staged);
    let _ = std::fs::remove_file(&old);
    std::fs::copy(new, &staged)?;
    std::fs::rename(exe, &old)?;
    if let Err(e) = std::fs::rename(&staged, exe) {
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    Ok(())
}

/// At start: the exe an update replaced, and the downloads an applied update left.
pub fn clean_up(exe: &Path, data: &Path) {
    let _ = std::fs::remove_file(old_exe(exe));
    let updates = data.join("updates");
    if updates.join("applied").exists() {
        let _ = std::fs::remove_dir_all(&updates);
    }
}

// ---------- In the app ----------

/// Starts updates: clears what an applied update left, then checks on schedule.
pub fn start(app: &tauri::AppHandle, data: &henia_core::data::DataDir) -> Arc<Updater> {
    use tauri::Emitter;
    if let Ok(exe) = std::env::current_exe() {
        clean_up(&exe, &data.path);
    }
    let handle = app.clone();
    let updater = Updater::new(
        BASE_URL,
        PUBKEY,
        &app.package_info().version.to_string(),
        data.portable,
        &data.path,
        Box::new(move |view| {
            let _ = handle.emit("update", view);
        }),
    );
    let runner = updater.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(first_delay(crate::tray::rand_token())).await;
        loop {
            if runner.settings().auto {
                runner.check().await;
            }
            tokio::time::sleep(next_delay(crate::tray::rand_token())).await;
        }
    });
    updater
}

#[tauri::command]
pub fn get_update(updater: tauri::State<'_, Arc<Updater>>) -> View {
    updater.view()
}

#[tauri::command]
pub async fn check_update(updater: tauri::State<'_, Arc<Updater>>) -> Result<View, String> {
    updater.check().await;
    Ok(updater.view())
}

#[tauri::command]
pub fn set_update_settings(
    updater: tauri::State<'_, Arc<Updater>>,
    channel: Channel,
    auto: bool,
) -> View {
    updater.set_settings(UpdateSettings { channel, auto });
    updater.view()
}

/// Applies the ready update, only ever called after the user agreed: from the dialog, or
/// by quitting Henia with it waiting. The package is verified once more first. On success
/// the caller ends this process; the core restores the sessions after the restart.
pub async fn apply(app: &tauri::AppHandle, updater: &Updater) -> Result<Handover, String> {
    let (version, file, bytes, asset) = updater
        .ready_package()
        .inspect_err(|e| updater.fail(ErrorKind::Signature, e.clone(), None))?;
    let failed = |e: String| {
        let message = format!(
            "The update could not be applied ({e}). Henia keeps running on the current version."
        );
        updater.fail(ErrorKind::Install, message.clone(), Some(asset.url.clone()));
        message
    };
    if updater.portable {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let dir = exe.parent().ok_or("The app folder is unknown.")?;
        if !writable(dir) {
            let message = format!("Henia cannot write to {}, so it cannot replace its exe. Download {version} by hand and put it there.", dir.display());
            updater.fail(
                ErrorKind::NotWritable,
                message.clone(),
                Some(asset.url.clone()),
            );
            return Err(message);
        }
        swap_exe(&exe, &file).map_err(|e| failed(e.to_string()))?;
        updater.mark_applied();
        // The new exe takes over the data folder: it must not find this one still holding it.
        let _ = std::fs::remove_file(updater.dir.parent().unwrap_or(dir).join("instance.port"));
        // Outside Henia's job: the new Henia must outlive this one.
        henia_core::process::release();
        if let Err(e) =
            henia_core::process::spawn_detached(&mut std::process::Command::new(&exe), 0)
        {
            henia_core::process::rearm();
            return Err(failed(e.to_string()));
        }
        return Ok(Handover::Spawned);
    }
    #[cfg(windows)]
    {
        // The verified NSIS installer, run as Tauri's updater runs it: passive, as an
        // update, starting Henia again when done. A copy in the temp folder, so the next
        // start can clear the updates folder while the installer may still be closing. The
        // bytes written are the ones just verified.
        let _ = (app, &file);
        let setup = std::env::temp_dir().join(format!("henia-{version}-setup.exe"));
        std::fs::write(&setup, &bytes).map_err(|e| failed(e.to_string()))?;
        henia_core::process::release();
        let mut command = std::process::Command::new(&setup);
        command.args(["/P", "/UPDATE", "/R"]);
        if let Err(e) = henia_core::process::spawn_detached(&mut command, 0) {
            henia_core::process::rearm();
            return Err(failed(e.to_string()));
        }
        updater.mark_applied();
        if let Some(data) = updater.dir.parent() {
            let _ = std::fs::remove_file(data.join("instance.port"));
        }
        Ok(Handover::Spawned)
    }
    #[cfg(not(windows))]
    {
        use tauri_plugin_updater::UpdaterExt;
        let url = updater
            .manifest_url()
            .parse()
            .map_err(|e: url::ParseError| e.to_string())?;
        let update = app
            .updater_builder()
            .pubkey(PUBKEY)
            .endpoints(vec![url])
            .map_err(|e| e.to_string())?
            .build()
            .map_err(|e| e.to_string())?
            .check()
            .await
            .map_err(|e| e.to_string())?
            .filter(|u| u.version == version)
            .ok_or("This update is no longer offered.")?;
        updater.mark_applied();
        // The restarted Henia must outlive this process.
        henia_core::process::release();
        if let Err(e) = update.install(bytes) {
            henia_core::process::rearm();
            return Err(failed(e.to_string()));
        }
        Ok(Handover::Restart)
    }
}

/// Restart and update, from the dialog.
#[tauri::command]
pub async fn install_update(
    app: tauri::AppHandle,
    updater: tauri::State<'_, Arc<Updater>>,
) -> Result<(), String> {
    match apply(&app, &updater).await? {
        Handover::Spawned => app.exit(0),
        Handover::Restart => app.restart(),
    }
    Ok(())
}

/// At start, before the window opens: an update the user quit Henia with is applied now.
/// When it cannot be (offline on macOS or Linux, a folder Henia cannot write), Henia starts
/// as usual and the update keeps waiting in the sidebar.
pub fn apply_at_start(app: &tauri::AppHandle, updater: &Updater) {
    // A debug build may share the data folder of the installed app: it never installs.
    if cfg!(debug_assertions) || !updater.has_pending() {
        return;
    }
    let applied = tauri::async_runtime::block_on(async {
        tokio::time::timeout(Duration::from_secs(10), apply(app, updater)).await
    });
    match applied {
        Ok(Ok(Handover::Spawned)) => std::process::exit(0),
        Ok(Ok(Handover::Restart)) => app.restart(),
        // A failure set the error the settings show; a timeout leaves the update ready.
        Ok(Err(_)) | Err(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};

    fn read_line(reader: &mut impl BufRead) -> String {
        let mut line = String::new();
        let _ = reader.read_line(&mut line);
        line
    }
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A test key made with `tauri signer generate`, and the signature of PAYLOAD for 0.2.0.
    const TEST_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI4QThEMEEyOUFCRUI4RDcKUldUWHVMNmFvdENvdU5hY3hYQmZnL1BRSVJOeGZYVmxZYi9BREcwRWlSeVdzSmVKaGtzKzZZQ3IK";
    const TEST_SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUWHVMNmFvdENvdUxmRm5QMEtpZ2dRWCtGRzFtM25NWVBTVmNqTkdscFVRaTh3ajE3cVJIRGhIQVh1VU9OZTZQSU1jQW0xaFlUR3AyT0F3c3RDTGNDcG9HbXhRVmdKZUFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk0NjE0MjY3CWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjowLjIuMApmbHRrb3VDQ3RLcVJON1VPSE8xcHBwZ1BSOFV6dzA2R05ld1BIWGlKNmFwVUhsTDBJYURBRGUxcU92SVVQSGJyL0NQN0s5a21UbFJXNGhPL2ROeTVEQT09Cg==";
    const PAYLOAD: &[u8] = b"henia update payload 0.2.0\n";

    /// A local update server: answers the manifest (or 404) and the file, honours Range,
    /// and can cut the first file download after `cut` bytes.
    fn server(
        manifest: Option<String>,
        file: Vec<u8>,
        cut: Option<usize>,
    ) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let downloads = Arc::new(AtomicUsize::new(0));
        let counted = downloads.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let request = read_line(&mut reader);
                let mut range = 0usize;
                loop {
                    let header = read_line(&mut reader);
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = header.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        range = v.trim().trim_end_matches('-').parse().unwrap_or(0);
                    }
                }
                let mut out = stream;
                let path = request.split_whitespace().nth(1).unwrap_or("").to_string();
                if path.ends_with(".json") {
                    match &manifest {
                        Some(body) => {
                            let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                        }
                        None => {
                            let _ = write!(out, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        }
                    }
                    continue;
                }
                let n = counted.fetch_add(1, Ordering::SeqCst);
                let body = &file[range.min(file.len())..];
                let status = if range > 0 {
                    "206 Partial Content"
                } else {
                    "200 OK"
                };
                let _ = write!(
                    out,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                match cut {
                    // The first download stops half way, as on a dropped connection.
                    Some(at) if n == 0 => {
                        let _ = out.write_all(&body[..at.min(body.len())]);
                    }
                    _ => {
                        let _ = out.write_all(body);
                    }
                }
            }
        });
        (base, downloads)
    }

    fn manifest(base: &str, version: &str, signature: &str) -> String {
        serde_json::json!({
            "version": version,
            "notes": "Faster startup.",
            "pub_date": "2026-03-01T00:00:00Z",
            "platforms": { platform(): { "url": format!("{base}/v1/files/{version}/henia_{version}.exe"), "signature": signature, "size": PAYLOAD.len() } }
        })
        .to_string()
    }

    fn updater(base: &str, current: &str, data: &Path) -> Arc<Updater> {
        Updater::new(base, TEST_PUBKEY, current, true, data, Box::new(|_| {}))
    }

    struct TestDirectory(PathBuf);

    impl std::ops::Deref for TestDirectory {
        type Target = Path;

        fn deref(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                eprintln!("Could not remove the updater test directory: {error}");
            }
        }
    }

    fn temp() -> TestDirectory {
        let dir =
            std::env::temp_dir().join(format!("henia-updates-{:x}", crate::tray::rand_token()));
        std::fs::create_dir(&dir).unwrap();
        TestDirectory(dir)
    }

    #[test]
    fn the_test_directory_removes_its_files_when_the_owner_drops() {
        let path = {
            let dir = temp();
            std::fs::write(dir.join("test.txt"), b"temporary").unwrap();
            dir.to_path_buf()
        };
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn no_manifest_means_no_update_and_no_error() {
        let (base, _) = server(None, vec![], None);
        let data = temp();
        assert_eq!(
            updater(&base, "0.1.0", &data).check().await,
            Status::UpToDate
        );
    }

    #[tokio::test]
    async fn the_same_version_is_up_to_date() {
        let (files, downloads) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        assert_eq!(
            updater(&base, "0.2.0", &data).check().await,
            Status::UpToDate
        );
        assert_eq!(downloads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn an_older_version_is_never_downloaded() {
        let (base, downloads) = server(None, PAYLOAD.to_vec(), None);
        let data = temp();
        let (base2, _) = server(Some(manifest(&base, "0.2.0", TEST_SIG)), vec![], None);
        assert_eq!(
            updater(&base2, "0.3.0", &data).check().await,
            Status::UpToDate
        );
        assert_eq!(downloads.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_newer_version_downloads_by_itself_and_waits_for_the_user() {
        let (files, _) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        let u = updater(&base, "0.1.0", &data);
        let status = u.check().await;
        assert!(
            matches!(status, Status::Ready { ref version, .. } if version == "0.2.0"),
            "{status:?}"
        );
        // Nothing is applied without the user: the package just waits, verified.
        let (version, file, bytes, _) = u.ready_package().unwrap();
        assert_eq!((version.as_str(), bytes.as_slice()), ("0.2.0", PAYLOAD));
        assert!(file.exists());
        // The user says Later: a second check keeps it ready without downloading again.
        assert!(matches!(u.check().await, Status::Ready { .. }));
    }

    #[tokio::test]
    async fn a_ready_update_outlives_a_restart_without_the_network() {
        let (files, _) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        assert!(matches!(
            updater(&base, "0.1.0", &data).check().await,
            Status::Ready { .. }
        ));
        // The next start: no server at all, the update is ready at once.
        let again = updater("http://127.0.0.1:9", "0.1.0", &data);
        assert!(again.has_pending());
        assert!(
            matches!(again.view().status, Status::Ready { ref version, ref notes, .. } if version == "0.2.0" && notes == "Faster startup.")
        );
        assert_eq!(again.ready_package().unwrap().2, PAYLOAD);
        // Offline at start: the hourly check fails, the update still waits in the sidebar.
        let status = again.check().await;
        assert!(
            matches!(
                status,
                Status::Error {
                    kind: ErrorKind::Network,
                    ..
                }
            ),
            "{status:?}"
        );
        assert_eq!(
            again.view().ready.map(|r| r.version).as_deref(),
            Some("0.2.0")
        );
    }

    #[tokio::test]
    async fn a_pending_update_that_is_not_newer_or_was_tampered_with_is_dropped() {
        let (files, _) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        updater(&base, "0.1.0", &data).check().await;
        // Already on 0.2.0, say installed by hand: nothing waits, the record is gone.
        assert!(!updater(&base, "0.2.0", &data).has_pending());
        assert!(!data.join("updates/pending.json").exists());

        let data = temp();
        updater(&base, "0.1.0", &data).check().await;
        std::fs::write(data.join("updates/henia_0.2.0.exe"), b"tampered").unwrap();
        assert!(!updater(&base, "0.1.0", &data).has_pending());
        assert!(!data.join("updates/henia_0.2.0.exe").exists());
    }

    #[tokio::test]
    async fn an_applied_update_is_not_applied_twice() {
        let (files, _) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        let u = updater(&base, "0.1.0", &data);
        u.check().await;
        u.mark_applied();
        // Even when the install did not take, the next start clears it instead of looping.
        clean_up(&data.join("henia.exe"), &data);
        assert!(!updater(&base, "0.1.0", &data).has_pending());
    }

    #[tokio::test]
    async fn switching_the_channel_drops_the_pending_update() {
        let (files, _) = server(None, PAYLOAD.to_vec(), None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        let u = updater(&base, "0.1.0", &data);
        u.check().await;
        u.set_settings(UpdateSettings {
            channel: Channel::Beta,
            auto: true,
        });
        assert!(!updater(&base, "0.1.0", &data).has_pending());
    }

    #[tokio::test]
    async fn a_bad_signature_deletes_the_file_and_keeps_the_current_version() {
        let mut tampered = PAYLOAD.to_vec();
        tampered[0] = b'H';
        let (files, _) = server(None, tampered, None);
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        let u = updater(&base, "0.1.0", &data);
        let status = u.check().await;
        assert!(
            matches!(
                status,
                Status::Error {
                    kind: ErrorKind::Signature,
                    ..
                }
            ),
            "{status:?}"
        );
        assert!(!data.join("updates/henia_0.2.0.exe").exists());
        assert!(u.ready_package().is_err());
    }

    #[test]
    fn a_signature_for_another_version_is_refused() {
        let asset = Asset {
            url: String::new(),
            signature: TEST_SIG.into(),
            size: None,
            sha256: None,
        };
        assert!(verify_package(PAYLOAD, &asset, TEST_PUBKEY, "0.2.0").is_ok());
        assert!(verify_package(PAYLOAD, &asset, TEST_PUBKEY, "0.3.0").is_err());
        let wrong_size = Asset {
            size: Some(3),
            ..asset
        };
        assert!(verify_package(PAYLOAD, &wrong_size, TEST_PUBKEY, "0.2.0").is_err());
    }

    #[tokio::test]
    async fn a_cut_download_resumes_where_it_stopped() {
        let (files, downloads) = server(None, PAYLOAD.to_vec(), Some(10));
        let (base, _) = server(Some(manifest(&files, "0.2.0", TEST_SIG)), vec![], None);
        let data = temp();
        let u = updater(&base, "0.1.0", &data);
        let first = u.check().await;
        assert!(
            matches!(
                first,
                Status::Error {
                    kind: ErrorKind::Network,
                    ..
                }
            ),
            "{first:?}"
        );
        assert_eq!(
            std::fs::metadata(data.join("updates/henia_0.2.0.exe.part"))
                .unwrap()
                .len(),
            10
        );
        let second = u.check().await;
        assert!(matches!(second, Status::Ready { .. }), "{second:?}");
        assert_eq!(downloads.load(Ordering::SeqCst), 2);
        assert_eq!(
            std::fs::read(data.join("updates/henia_0.2.0.exe")).unwrap(),
            PAYLOAD
        );
    }

    #[test]
    fn the_exe_swap_keeps_a_working_exe_and_cleans_up_next_start() {
        let dir = temp();
        let exe = dir.join("henia.exe");
        let new = dir.join("henia_0.2.0.exe");
        std::fs::write(&exe, b"old").unwrap();
        std::fs::write(&new, b"new").unwrap();
        swap_exe(&exe, &new).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
        assert_eq!(std::fs::read(old_exe(&exe)).unwrap(), b"old");
        clean_up(&exe, &dir);
        assert!(!old_exe(&exe).exists());
        // A missing new file changes nothing.
        assert!(swap_exe(&exe, &dir.join("missing.exe")).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"new");
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_detected() {
        let dir = temp();
        assert!(writable(&dir));
        assert!(!writable(&dir.join("does-not-exist")));
    }

    #[test]
    fn checks_run_after_half_a_minute_to_a_minute_then_hourly_with_a_spread() {
        for seed in [0, 1, 29, 30, 31, 299, 300, u64::MAX] {
            let first = first_delay(seed).as_secs();
            let next = next_delay(seed).as_secs();
            assert!((30..=60).contains(&first), "{first}");
            assert!((3600..3900).contains(&next), "{next}");
        }
    }

    #[test]
    fn file_names_from_the_server_are_plain() {
        assert_eq!(
            file_name("https://x/v1/files/0.2.0/henia_0.2.0_x64.exe").as_deref(),
            Some("henia_0.2.0_x64.exe")
        );
        assert_eq!(file_name("https://x/v1/files/0.2.0/..%2Fevil"), None);
    }

    #[test]
    fn manifests_are_picked_by_channel_and_build() {
        let data = temp();
        let u = updater("https://u.example/", "0.1.0", &data);
        assert_eq!(
            u.manifest_url(),
            "https://u.example/v1/stable/portable.json"
        );
        u.set_settings(UpdateSettings {
            channel: Channel::Beta,
            auto: true,
        });
        assert_eq!(u.manifest_url(), "https://u.example/v1/beta/portable.json");
        let installed = Updater::new(
            "https://u.example",
            TEST_PUBKEY,
            "0.1.0",
            false,
            &data,
            Box::new(|_| {}),
        );
        assert_eq!(
            installed.manifest_url(),
            "https://u.example/v1/beta/latest.json"
        );
    }
}
