//! Проверка подписанного продуктового модуля до передачи доверенному установщику.
use base64::Engine;
use henia_protocol::{
    SpaceRuntimeUpdate as View, SpaceRuntimeUpdateCode as Code, SpaceRuntimeUpdateState as State,
};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Jobs {
    statuses: HashMap<String, View>,
    running: HashSet<String>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    lifecycle: HashSet<String>,
    /// Held while a space's module is being started or replaced.
    starting: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
    /// Spaces with a repeat of the update already waiting, and how often it was repeated.
    repeats: HashMap<String, (bool, u32)>,
    /// Spaces whose leftover connection projects are waiting to be removed, or could not be.
    tidying: HashSet<String>,
    lifecycle_tasks: Vec<tokio::task::JoinHandle<()>>,
    stopped: bool,
}
struct LifecycleReservation {
    updates: Arc<Updates>,
    id: String,
}
impl Drop for LifecycleReservation {
    fn drop(&mut self) {
        crate::lock(&self.updates.jobs).lifecycle.remove(&self.id);
    }
}
pub(crate) struct Updates {
    epoch: String,
    jobs: Mutex<Jobs>,
    slots: Arc<tokio::sync::Semaphore>,
    stop: tokio_util::sync::CancellationToken,
    shutdown: tokio::sync::Mutex<()>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoteJob {
    pub id: String,
    pub page: String,
    pub project: Option<String>,
}
fn identifier(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn project_identifier(value: &str) -> bool {
    !value.is_empty() && value.len() <= 64 && value.bytes().all(|c| c.is_ascii_digit())
}
fn remote_map(store: &crate::store::Store) -> Result<HashMap<String, RemoteJob>, String> {
    let records: HashMap<String, RemoteJob> = store
        .json_setting("office_update_jobs")?
        .unwrap_or_default();
    if records.len() > 2
        || records.iter().any(|(profile, job)| {
            !identifier(profile)
                || !identifier(&job.id)
                || !identifier(&job.page)
                || job.project.as_ref().is_some_and(|p| !project_identifier(p))
        })
    {
        return Err("Office update cleanup metadata is invalid.".into());
    }
    Ok(records)
}
pub(crate) fn require_clean_profile(store: &crate::store::Store, id: &str) -> Result<(), String> {
    if remote_map(store)?.contains_key(id) {
        return Err("Office update cleanup is required before changing this profile.".into());
    }
    Ok(())
}
pub(crate) fn remote_job(
    shared: &crate::app::Shared,
    profile: &str,
) -> Result<Option<RemoteJob>, String> {
    let _guard = crate::lock(&shared.office_updates.jobs);
    Ok(remote_map(&shared.store)?.remove(profile))
}
pub(crate) fn remember_remote(
    shared: &crate::app::Shared,
    profile: &str,
    job: RemoteJob,
) -> Result<(), String> {
    let _guard = crate::lock(&shared.office_updates.jobs);
    let mut records = remote_map(&shared.store)?;
    if !identifier(profile)
        || !identifier(&job.id)
        || !identifier(&job.page)
        || job.project.as_ref().is_some_and(|p| !project_identifier(p))
        || (records.len() >= 2 && !records.contains_key(profile))
    {
        return Err("Office update cleanup is required.".into());
    }
    records.insert(profile.into(), job);
    shared
        .store
        .set_json_setting("office_update_jobs", &records)
}
pub(crate) fn forget_remote(
    shared: &crate::app::Shared,
    profile: &str,
    id: &str,
) -> Result<(), String> {
    let _guard = crate::lock(&shared.office_updates.jobs);
    let mut records = remote_map(&shared.store)?;
    if records.get(profile).is_some_and(|job| job.id == id) {
        records.remove(profile);
    }
    shared
        .store
        .set_json_setting("office_update_jobs", &records)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedRelease {
    manifest: String,
    signature: String,
}
pub(crate) fn cached(shared: &crate::app::Shared) -> Option<Verified> {
    let cached: CachedRelease = shared
        .store
        .json_setting("office_update_release")
        .ok()
        .flatten()?;
    verify(
        cached.manifest.as_bytes(),
        &cached.signature,
        PUBLIC_KEY,
        env!("CARGO_PKG_VERSION"),
    )
    .ok()
}
async fn limited(
    response: reqwest::Response,
    limit: usize,
    diagnostic: &mut crate::diagnostics::StepSpan,
) -> Result<Vec<u8>, Code> {
    if response
        .content_length()
        .is_some_and(|size| size > limit as u64)
    {
        diagnostic.finish("size_limit");
        return Err(Code::Signature);
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        diagnostic.http_error(&error);
        Code::Network
    })? {
        if bytes.len() + chunk.len() > limit {
            diagnostic.finish("size_limit");
            return Err(Code::Signature);
        }
        bytes.extend_from_slice(&chunk);
    }
    diagnostic.bytes = Some(bytes.len() as u64);
    diagnostic.finish("ok");
    Ok(bytes)
}
async fn fetch(
    diagnostics: &crate::diagnostics::Diagnostics,
    context: &str,
) -> Result<(Verified, CachedRelease), Code> {
    let mut build = diagnostics.step("office_update", "client_build", Some(context));
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(std::time::Duration::from_secs(5))
        .build()
        .map_err(|error| {
            build.http_error(&error);
            Code::Network
        })?;
    build.finish("ok");
    let base = format!(
        "{ORIGIN}/v1/files/{}/{MANIFEST_NAME}",
        env!("CARGO_PKG_VERSION")
    );
    let mut request = diagnostics.step("office_update", "manifest_request", Some(context));
    let response = client.get(&base).send().await.map_err(|error| {
        request.http_error(&error);
        Code::Network
    })?;
    request.http_status = Some(response.status().as_u16());
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        request.finish("release_unavailable");
        return Err(Code::ReleaseUnavailable);
    }
    if !response.status().is_success() {
        request.finish("http_status");
        return Err(Code::Network);
    }
    request.finish("ok");
    let mut body = diagnostics.step("office_update", "manifest_body", Some(context));
    let manifest = limited(response, MAX_MANIFEST, &mut body).await?;
    let mut request = diagnostics.step("office_update", "signature_request", Some(context));
    let response = client
        .get(format!("{base}.sig"))
        .send()
        .await
        .map_err(|error| {
            request.http_error(&error);
            Code::Network
        })?;
    request.http_status = Some(response.status().as_u16());
    if !response.status().is_success() {
        request.finish("http_status");
        return Err(Code::Signature);
    }
    request.finish("ok");
    let mut body = diagnostics.step("office_update", "signature_body", Some(context));
    let signed = String::from_utf8(limited(response, 8192, &mut body).await?)
        .map_err(|_| Code::Signature)?;
    let mut signature = diagnostics.step("office_update", "signature_verify", Some(context));
    let verified =
        verify(&manifest, &signed, PUBLIC_KEY, env!("CARGO_PKG_VERSION")).map_err(|_| {
            signature.finish("signature");
            Code::Signature
        })?;
    signature.finish("ok");
    let cached = CachedRelease {
        manifest: String::from_utf8(manifest).map_err(|_| Code::Signature)?,
        signature: signed,
    };
    Ok((verified, cached))
}

/// A checked manifest and the archive it is about.
type Package = (Verified, Vec<u8>);

fn stand_in() -> &'static Mutex<Option<Package>> {
    static PACKAGE: std::sync::OnceLock<Mutex<Option<Package>>> = std::sync::OnceLock::new();
    PACKAGE.get_or_init(Default::default)
}

/// Tests put a package of their own in place of the published one. The manifest is checked
/// as always, except for its signature.
#[doc(hidden)]
pub fn set_package_for_tests(manifest: &[u8], asset: Vec<u8>) -> Result<(), String> {
    let parsed: Manifest = serde_json::from_slice(manifest).map_err(|e| e.to_string())?;
    let verified = validate(parsed, manifest, env!("CARGO_PKG_VERSION"))?;
    *crate::lock(stand_in()) = Some((verified, asset));
    Ok(())
}

/// The signed package of this version, for a server it is sent to from here.
pub(crate) async fn package(shared: &crate::app::Shared) -> Result<Package, String> {
    if let Some(package) = crate::lock(stand_in()).clone() {
        return Ok(package);
    }
    let told = |code: Code| {
        match code {
            Code::ReleaseUnavailable => "There is no package for servers of this version yet.",
            Code::Signature => "The package for servers is not signed as it should be.",
            _ => "The package for servers could not be downloaded.",
        }
        .to_string()
    };
    let diagnostics = shared.diagnostics.capture();
    let context = crate::new_id();
    let verified = match cached(shared) {
        Some(verified) => verified,
        None => {
            let (verified, release) = fetch(&diagnostics, &context).await.map_err(told)?;
            shared
                .store
                .set_json_setting("office_update_release", &release)?;
            verified
        }
    };
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(verified.asset_url())
        .send()
        .await
        .ok()
        .filter(|r| r.status().is_success())
        .ok_or_else(|| told(Code::Network))?;
    let mut body = diagnostics.step("office_update", "manifest_body", Some(&context));
    let bytes = limited(response, MAX_ASSET as usize, &mut body)
        .await
        .map_err(told)?;
    Ok((verified, bytes))
}

pub(crate) fn start(shared: &Arc<crate::app::Shared>, id: &str) -> Result<View, String> {
    let admission_shared = shared.clone();
    let admission_id = id.to_owned();
    let work_id = id.to_owned();
    let diagnostics = shared.diagnostics.capture();
    let weak = Arc::downgrade(shared);
    let weak_events = weak.clone();
    let space_id = id.to_owned();
    let publish = Arc::new(move |update: View| {
        if let Some(shared) = weak_events.upgrade() {
            shared.diagnostics.office_update(&space_id, &update);
            let _ = shared.events.send((
                String::new(),
                henia_protocol::Event::SpaceRuntimeUpdateChanged {
                    space_id: space_id.clone(),
                    update,
                },
            ));
        }
    });
    shared.office_updates.check(
        id.into(),
        publish,
        move || crate::spaces::profile(&admission_shared.store, &admission_id).map(|_| ()),
        move |stop| async move {
            let Some(shared) = weak.upgrade() else {
                return (State::Error, Some(Code::Cancelled), None);
            };
            let space = match crate::spaces::profile(&shared.store, &work_id) {
                Ok(space) => space,
                Err(_) => return (State::Error, Some(Code::ConfigMissing), None),
            };
            if space.adapter != "web_platform" || space.runtime_url.is_none() {
                return (State::Unsupported, Some(Code::ConfigMissing), None);
            }
            let operation = shared.office_updates.get(&space.id).operation_id.unwrap_or_else(|| space.id.clone());
            let verified = if let Some(cached) = cached(&shared) {
                cached
            } else {
                let result = tokio::select! {
                    _=stop.cancelled()=>return (State::Error,Some(Code::Cancelled),None),
                    result=tokio::time::timeout(std::time::Duration::from_secs(5),fetch(&diagnostics, &operation))=>result,
                };
                match result {
                    Ok(Ok((verified, cached))) => {
                        if shared
                            .store
                            .set_json_setting("office_update_release", &cached)
                            .is_err()
                        {
                            return (State::Error, Some(Code::Other), None);
                        }
                        verified
                    }
                    Ok(Err(code)) => {
                        return (
                            if code == Code::ReleaseUnavailable {
                                State::Unsupported
                            } else {
                                State::Error
                            },
                            Some(code),
                            None,
                        )
                    }
                    Err(_) => return (State::Error, Some(Code::Network), None),
                }
            };
            let staged = crate::space_runtime::stage_update(&shared, &space, &verified, stop.clone()).await;
            if !matches!(staged, (State::Staged, ..) | (State::Deferred, Some(Code::LegacyRunning), _)) {
                return staged;
            }
            // The server finishes a replacement that has begun even when Henia closes.
            let applied = tokio::select! {
                _=stop.cancelled()=>return (State::Error,Some(Code::Cancelled),None),
                applied=crate::space_runtime::apply_update(&shared, &space)=>applied,
            };
            repeat_later(&shared, &space.id, &applied.0, applied.1);
            applied
        },
    )
}

/// The check that opening a space makes. After a failed replacement it is left to the repeat
/// and to the button: a reconnect that replaced the module again would cut itself off forever.
pub(crate) fn start_on_open(shared: &Arc<crate::app::Shared>, id: &str) {
    if !shared.office_updates.failed(id) {
        let _ = start(shared, id);
    }
}

/// Comes back to an update that could not be applied: for as long as people work in the
/// space, and once after anything else: every attempt cuts the connections of the space. Nobody has to press anything for it.
fn repeat_later(shared: &Arc<crate::app::Shared>, id: &str, state: &State, code: Option<Code>) {
    if !shared.office_updates.repeats(id, state, code) {
        return;
    }
    let (weak, id) = (Arc::downgrade(shared), id.to_owned());
    let stop = shared.office_updates.stop.child_token();
    tokio::spawn(async move {
        tokio::select! {
            _ = stop.cancelled() => return,
            _ = tokio::time::sleep(std::time::Duration::from_secs(300)) => {}
        }
        let Some(shared) = weak.upgrade() else { return };
        if let Some(entry) = crate::lock(&shared.office_updates.jobs)
            .repeats
            .get_mut(&id)
        {
            entry.0 = false;
        }
        // A closed space is left alone; opening it checks again.
        if shared.spaces.existing_cdp(&id).await.is_some() {
            let _ = start(&shared, &id);
        }
    });
}

/// Removes the connection projects earlier starts of the module left behind. Right after a
/// start the old one may still hold processes that are ending, so this comes later, and
/// again when something was still running there.
pub(crate) fn tidy_later(shared: &Arc<crate::app::Shared>, id: &str) {
    const PAUSES: [u64; 3] = [90, 600, 3600];
    if !crate::lock(&shared.office_updates.jobs)
        .tidying
        .insert(id.into())
    {
        return;
    }
    let (weak, id) = (Arc::downgrade(shared), id.to_owned());
    let stop = shared.office_updates.stop.child_token();
    tokio::spawn(async move {
        for pause in PAUSES {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(std::time::Duration::from_secs(pause)) => {}
            }
            let Some(shared) = weak.upgrade() else { return };
            let done = tokio::select! {
                _ = stop.cancelled() => return,
                done = crate::space_runtime::tidy(&shared, &id) => done,
            };
            if done {
                crate::lock(&shared.office_updates.jobs).tidying.remove(&id);
                return;
            }
        }
    });
}

pub(crate) fn mark_updated(shared: &crate::app::Shared, id: &str, version: &str) {
    if version != env!("CARGO_PKG_VERSION") {
        return;
    }
    let mut jobs = crate::lock(&shared.office_updates.jobs);
    let mut status = jobs.statuses.get(id).cloned().unwrap_or_else(|| View {
        epoch: shared.office_updates.epoch.clone(),
        revision: 0,
        state: State::Idle,
        target_version: env!("CARGO_PKG_VERSION").into(),
        operation_id: None,
        installed_version: None,
        code: None,
    });
    if status.revision >= 9_007_199_254_740_991 {
        return;
    }
    status.revision += 1;
    status.state = State::Updated;
    status.installed_version = Some(version.into());
    status.code = None;
    if jobs.statuses.len() >= 128 && !jobs.statuses.contains_key(id) {
        return;
    }
    jobs.statuses.insert(id.into(), status.clone());
    drop(jobs);
    shared.diagnostics.office_update(id, &status);
    let _ = shared.events.send((
        String::new(),
        henia_protocol::Event::SpaceRuntimeUpdateChanged {
            space_id: id.into(),
            update: status,
        },
    ));
}
impl Default for Updates {
    fn default() -> Self {
        Self {
            epoch: crate::new_id(),
            jobs: Default::default(),
            slots: Arc::new(tokio::sync::Semaphore::new(2)),
            stop: Default::default(),
            shutdown: Default::default(),
        }
    }
}
impl Updates {
    /// Notes how a replacement went and tells whether to come back to it later.
    fn repeats(&self, id: &str, state: &State, code: Option<Code>) -> bool {
        const FAILURES: u32 = 1;
        let mut jobs = crate::lock(&self.jobs);
        let entry = jobs.repeats.entry(id.into()).or_default();
        if *state == State::Updated {
            *entry = (false, 0);
            return false;
        }
        if code != Some(Code::Busy) {
            entry.1 += 1;
        }
        if entry.0 || entry.1 > FAILURES {
            return false;
        }
        entry.0 = true;
        true
    }
    /// Did the module fail to be replaced since Henia started?
    fn failed(&self, id: &str) -> bool {
        crate::lock(&self.jobs)
            .repeats
            .get(id)
            .is_some_and(|(_, failures)| *failures > 0)
    }
    pub(crate) fn starting(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        crate::lock(&self.jobs)
            .starting
            .entry(id.into())
            .or_default()
            .clone()
    }
    pub(crate) async fn lifecycle<T, F, V>(
        self: &Arc<Self>,
        id: String,
        validate: V,
        operation: F,
    ) -> Result<T, String>
    where
        T: Send + 'static,
        F: std::future::Future<Output = Result<T, String>> + Send + 'static,
        V: FnOnce() -> Result<(), String>,
    {
        let (send, receive) = tokio::sync::oneshot::channel();
        {
            let mut jobs = crate::lock(&self.jobs);
            if jobs.stopped || jobs.running.contains(&id) || jobs.lifecycle.contains(&id) {
                return Err(
                    "An Office update or profile operation is running. Try again when it finishes."
                        .into(),
                );
            }
            validate()?;
            jobs.lifecycle.insert(id.clone());
            let reservation = LifecycleReservation {
                updates: self.clone(),
                id,
            };
            jobs.lifecycle_tasks.retain(|task| !task.is_finished());
            jobs.lifecycle_tasks.push(tokio::spawn(async move {
                let result = operation.await;
                drop(reservation);
                let _ = send.send(result);
            }));
        }
        receive
            .await
            .map_err(|_| "The Office profile operation failed.".to_owned())?
    }
    pub(crate) fn get(&self, id: &str) -> View {
        crate::lock(&self.jobs)
            .statuses
            .get(id)
            .cloned()
            .unwrap_or_else(|| View {
                epoch: self.epoch.clone(),
                revision: 0,
                state: State::Idle,
                target_version: env!("CARGO_PKG_VERSION").into(),
                operation_id: None,
                installed_version: None,
                code: None,
            })
    }
    pub(crate) fn check<F, Fut, V>(
        self: &Arc<Self>,
        id: String,
        publish: Arc<dyn Fn(View) + Send + Sync>,
        validate: V,
        run: F,
    ) -> Result<View, String>
    where
        F: FnOnce(tokio_util::sync::CancellationToken) -> Fut + Send + 'static,
        V: FnOnce() -> Result<(), String>,
        Fut: std::future::Future<Output = (State, Option<Code>, Option<String>)> + Send + 'static,
    {
        let mut jobs = crate::lock(&self.jobs);
        if jobs.stopped {
            return Err("Office updater is closing.".into());
        }
        if jobs.lifecycle.contains(&id) {
            return Err(
                "An Office profile operation is running. Try again when it finishes.".into(),
            );
        }
        if jobs.running.contains(&id) {
            return Ok(jobs.statuses[&id].clone());
        }
        validate()?;
        if jobs.statuses.len() >= 128 && !jobs.statuses.contains_key(&id) {
            return Err("Too many Office update profiles.".into());
        }
        let permit = self
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| "Two Office update jobs are already running.")?;
        let previous = jobs.statuses.get(&id);
        let revision = previous.map_or(0, |s| s.revision);
        if revision >= 9_007_199_254_740_989 {
            return Err("Restart Henia to continue Office update checks.".into());
        }
        let status = View {
            epoch: self.epoch.clone(),
            revision: revision + 1,
            state: State::Checking,
            target_version: env!("CARGO_PKG_VERSION").into(),
            operation_id: Some(crate::new_id()),
            installed_version: previous.and_then(|s| s.installed_version.clone()),
            code: None,
        };
        jobs.statuses.insert(id.clone(), status.clone());
        jobs.running.insert(id.clone());
        let updates = self.clone();
        let token = self.stop.child_token();
        let notify = publish.clone();
        let (begun, begin) = tokio::sync::oneshot::channel();
        jobs.tasks.retain(|task| !task.is_finished());
        jobs.tasks.push(tokio::spawn(async move {
            let _permit = permit;
            let _ = begin.await;
            use futures_util::FutureExt;
            let deadline_stop = token.clone();
            let work = std::panic::AssertUnwindSafe(async move { run(token).await }).catch_unwind();
            tokio::pin!(work);
            let completed = tokio::select! {
                result=&mut work=>Ok(result),
                _=tokio::time::sleep(std::time::Duration::from_secs(260))=>{
                    deadline_stop.cancel();
                    tokio::time::timeout(std::time::Duration::from_secs(15),&mut work).await
                },
            };
            let result = match completed {
                Ok(Ok(result)) => result,
                _ => (State::Error, Some(Code::Other), None),
            };
            let next = {
                let mut jobs = crate::lock(&updates.jobs);
                jobs.running.remove(&id);
                let status = jobs
                    .statuses
                    .get_mut(&id)
                    .expect("owned Office update status");
                status.revision += 1;
                status.state = result.0;
                status.code = result.1;
                if let Some(version) = result.2 {
                    status.installed_version = Some(version);
                }
                status.clone()
            };
            notify(next);
        }));
        drop(jobs);
        publish(status.clone());
        let _ = begun.send(());
        Ok(status)
    }
    pub(crate) async fn shutdown(&self) {
        let _shutdown = self.shutdown.lock().await;
        let (tasks, lifecycle_tasks) = {
            let mut jobs = crate::lock(&self.jobs);
            jobs.stopped = true;
            self.stop.cancel();
            (
                std::mem::take(&mut jobs.tasks),
                std::mem::take(&mut jobs.lifecycle_tasks),
            )
        };
        futures_util::future::join_all(tasks.into_iter().map(|mut task| async move {
            if tokio::time::timeout(std::time::Duration::from_secs(10), &mut task)
                .await
                .is_err()
            {
                task.abort();
                let _ = task.await;
            }
        }))
        .await;
        // These own profile shutdowns must finish before App closes the browser.
        // Cancelling a caller does not cancel a close halfway through cleanup.
        let _ = futures_util::future::join_all(lifecycle_tasks).await;
        crate::lock(&self.jobs).running.clear();
    }
}

pub const ORIGIN: &str = "https://updates.henia.site";
pub const PLATFORM: &str = "linux-x86_64";
pub const MANIFEST_NAME: &str = "office-runtime-linux-x86_64.json";
pub const ASSET_NAME: &str = "office-runtime-linux-x86_64.tar.gz";
pub const MAX_ASSET: u64 = 128 * 1024 * 1024;
const MAX_MANIFEST: usize = 64 * 1024;
pub const PUBLIC_KEY: &str = match option_env!("HENIA_UPDATE_PUBKEY") {
    Some(key) => key,
    None => "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEE2QjY5ODg4NDMyNUNENzMKUldSenpTVkRpSmkycHNGNG1MY1VoLzVDUEVnN0s5eGxwTmRRMHZEbTE4VzYrOUVHMzZlb21EdU8K",
};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct File {
    pub sha256: String,
    pub size: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Files {
    #[serde(rename = "henia-core")]
    pub core: File,
    #[serde(rename = "office_server.py")]
    pub server: File,
    #[serde(rename = "office_bridge.py")]
    pub bridge: File,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compatibility {
    pub allowed_old_core_sha256: Vec<String>,
    pub schema_policy: String,
}
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    version: String,
    platform: String,
    origin: String,
    asset_sha256: String,
    asset_size: u64,
    files: Files,
    compatibility: Compatibility,
}

/// Конструктор закрыт: эти поля публикуются только после проверки exact raw bytes.
#[derive(Clone, Debug, Serialize)]
pub struct Verified {
    schema: u8,
    manifest_sha256: String,
    asset_sha256: String,
    asset_size: u64,
    files: Files,
    compatibility: Compatibility,
    #[serde(skip)]
    version: String,
}
impl Verified {
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn asset_url(&self) -> String {
        format!("{ORIGIN}/v1/files/{}/{ASSET_NAME}", self.version)
    }
    pub fn matches_asset(&self, bytes: &[u8]) -> bool {
        bytes.len() as u64 == self.asset_size
            && format!("{:x}", Sha256::digest(bytes)) == self.asset_sha256
    }
}

fn sha(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn safe_version(value: &str) -> bool {
    let fields: Vec<_> = value.split('.').collect();
    fields.len() == 3
        && fields.iter().all(|p| {
            !p.is_empty()
                && p.len() <= 6
                && p.bytes().all(|c| c.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        })
}
fn validate(manifest: Manifest, bytes: &[u8], expected: &str) -> Result<Verified, String> {
    if manifest.schema != 1
        || manifest.version != expected
        || !safe_version(expected)
        || manifest.platform != PLATFORM
        || manifest.origin != ORIGIN
    {
        return Err("Office update target does not match this release.".into());
    }
    if !sha(&manifest.asset_sha256) || !(1..=MAX_ASSET).contains(&manifest.asset_size) {
        return Err("Invalid Office package metadata.".into());
    }
    let mut total = 0u64;
    for file in [
        &manifest.files.core,
        &manifest.files.server,
        &manifest.files.bridge,
    ] {
        if !sha(&file.sha256) || !(1..=MAX_ASSET).contains(&file.size) {
            return Err("Invalid Office file metadata.".into());
        }
        total = total
            .checked_add(file.size)
            .ok_or("Office package is too large.")?;
    }
    if total > MAX_ASSET
        || manifest.files.server.size > 1024 * 1024
        || manifest.files.bridge.size > 1024 * 1024
    {
        return Err("Office package is too large.".into());
    }
    if manifest.compatibility.schema_policy != "unchanged"
        || manifest.compatibility.allowed_old_core_sha256.is_empty()
        || manifest.compatibility.allowed_old_core_sha256.len() > 32
        || manifest
            .compatibility
            .allowed_old_core_sha256
            .iter()
            .any(|s| !sha(s))
    {
        return Err("Office update has no compatible predecessor attestation.".into());
    }
    Ok(Verified {
        schema: 1,
        manifest_sha256: format!("{:x}", Sha256::digest(bytes)),
        asset_sha256: manifest.asset_sha256,
        asset_size: manifest.asset_size,
        files: manifest.files,
        compatibility: manifest.compatibility,
        version: manifest.version,
    })
}
fn decoded(value: &str) -> Result<String, String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.trim())
        .map_err(|_| "Invalid release signature encoding.")?;
    String::from_utf8(bytes).map_err(|_| "Invalid release signature encoding.".into())
}
fn signature(bytes: &[u8], signed: &str, key: &str, expected: &str) -> Result<(), String> {
    let key = PublicKey::decode(&decoded(key)?).map_err(|_| "Invalid release public key.")?;
    let signature =
        Signature::decode(&decoded(signed)?).map_err(|_| "Invalid release signature.")?;
    key.verify(bytes, &signature, true)
        .map_err(|_| "Office release signature does not match.")?;
    if signature
        .trusted_comment()
        .split('\t')
        .filter_map(|v| v.strip_prefix("version:"))
        .collect::<Vec<_>>()
        != [expected]
    {
        return Err("Office signature names a different release.".into());
    }
    Ok(())
}
pub fn verify(bytes: &[u8], signed: &str, key: &str, expected: &str) -> Result<Verified, String> {
    if bytes.len() > MAX_MANIFEST || signed.len() > 8192 {
        return Err("Office release metadata is too large.".into());
    }
    signature(bytes, signed, key, expected)?;
    let manifest: Manifest =
        serde_json::from_slice(bytes).map_err(|_| "Invalid Office release manifest.")?;
    validate(manifest, bytes, expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn cleanup_project_ids_match_the_platform_recovery_contract() {
        for value in ["1", "157", "00012"] {
            assert!(project_identifier(value));
        }
        for value in ["", "foreign-id", "../157", "12?files=1", &"1".repeat(65)] {
            assert!(!project_identifier(value));
        }
    }
    #[test]
    fn a_failed_replacement_is_not_started_again_by_every_reconnect() {
        let updates = Updates::default();
        assert!(!updates.failed("a"));
        // Waiting for people to finish stops nothing, so opening the space may look again.
        assert!(updates.repeats("a", &State::Deferred, Some(Code::Busy)));
        assert!(!updates.failed("a"));
        assert!(!updates.repeats("a", &State::Deferred, Some(Code::Ambiguous)));
        assert!(updates.failed("a"));
        assert!(!updates.failed("b"));
        assert!(updates.repeats("b", &State::Deferred, Some(Code::Ambiguous)));
        crate::lock(&updates.jobs).repeats.get_mut("b").unwrap().0 = false;
        assert!(!updates.repeats("b", &State::Deferred, Some(Code::Ambiguous)));
        updates.repeats("b", &State::Updated, None);
        assert!(!updates.failed("b"));
    }
    #[tokio::test]
    async fn lifecycle_reservation_survives_caller_abort_and_is_joined_at_shutdown() {
        let updates = Arc::new(Updates::default());
        let (entered, started) = tokio::sync::oneshot::channel();
        let (release, wait) = tokio::sync::oneshot::channel();
        let owner = updates.clone();
        let caller = tokio::spawn(async move {
            owner
                .lifecycle("profile".into(), || Ok(()), async move {
                    let _ = entered.send(());
                    let _ = wait.await;
                    Ok(())
                })
                .await
        });
        started.await.unwrap();
        let check = || {
            updates.check(
                "profile".into(),
                Arc::new(|_| panic!("not admitted")),
                || Ok(()),
                |_| async { (State::Current, None, None) },
            )
        };
        assert!(check().is_err());
        caller.abort();
        let _ = caller.await;
        assert!(check().is_err());
        let owner = updates.clone();
        let shutdown = tokio::spawn(async move {
            owner.shutdown().await;
        });
        let owner = updates.clone();
        let second_shutdown = tokio::spawn(async move {
            owner.shutdown().await;
        });
        tokio::task::yield_now().await;
        assert!(!shutdown.is_finished());
        assert!(!second_shutdown.is_finished());
        release.send(()).unwrap();
        shutdown.await.unwrap();
        second_shutdown.await.unwrap();
        assert!(crate::lock(&updates.jobs).lifecycle.is_empty());
        assert!(crate::lock(&updates.jobs).lifecycle_tasks.is_empty());
    }
    #[tokio::test]
    async fn admission_failure_does_not_publish_or_hold_a_slot() {
        let updates = Arc::new(Updates::default());
        assert!(updates
            .check(
                "missing".into(),
                Arc::new(|_| panic!("invalid profile was published")),
                || Err("Profile was deleted.".into()),
                |_| async { (State::Current, None, None) }
            )
            .is_err());
        assert_eq!(updates.get("missing").state, State::Idle);
        assert_eq!(updates.slots.available_permits(), 2);
        let failed: Result<(), String> = updates
            .lifecycle("missing".into(), || Ok(()), async {
                Err("own fixture failure".into())
            })
            .await;
        assert!(failed.is_err());
        assert!(updates
            .check(
                "missing".into(),
                Arc::new(|_| {}),
                || Ok(()),
                |_| async { (State::Current, None, None) }
            )
            .is_ok());
        updates.shutdown().await;
    }
    #[tokio::test]
    async fn checks_coalesce_bound_admission_and_shutdown_joins_jobs() {
        let updates = Arc::new(Updates::default());
        let messages = Arc::new(Mutex::new(Vec::new()));
        let captured = messages.clone();
        let publish: Arc<dyn Fn(View) + Send + Sync> =
            Arc::new(move |status| crate::lock(&captured).push(status));
        assert_eq!(updates.get("a").revision, 0);
        assert!(crate::lock(&updates.jobs).statuses.is_empty());
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let start = |id: &str| {
            let active = active.clone();
            updates.check(
                id.into(),
                publish.clone(),
                || Ok(()),
                move |stop| async move {
                    active.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    stop.cancelled().await;
                    active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    (State::Error, Some(Code::Cancelled), None)
                },
            )
        };
        let first = start("a").unwrap();
        let same = start("a").unwrap();
        assert_eq!(first.operation_id, same.operation_id);
        assert_eq!(first.revision, same.revision);
        assert!(start("b").is_ok());
        assert!(start("c").is_err());
        tokio::task::yield_now().await;
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 2);
        updates.shutdown().await;
        assert_eq!(active.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(updates.get("a").state, State::Error);
        assert_eq!(updates.get("a").revision, 2);
        assert!(start("c").is_err());
        assert_ne!(updates.epoch, Updates::default().epoch);
    }
    #[tokio::test]
    async fn panicking_job_cannot_leave_a_profile_permanently_checking() {
        let updates = Arc::new(Updates::default());
        updates
            .check(
                "a".into(),
                Arc::new(|_| {}),
                || Ok(()),
                |_| async { panic!("own test panic") },
            )
            .unwrap();
        tokio::task::yield_now().await;
        assert_eq!(updates.get("a").state, State::Error);
        updates.shutdown().await;
    }
    fn manifest() -> serde_json::Value {
        let file = json!({"size":4,"sha256":"a".repeat(64)});
        json!({"schema":1,"version":"0.2.0","origin":ORIGIN,"platform":PLATFORM,"asset_size":12,"asset_sha256":"b".repeat(64),
            "files":{"henia-core":file,"office_server.py":file,"office_bridge.py":file},
            "compatibility":{"allowed_old_core_sha256":["c".repeat(64)],"schema_policy":"unchanged"}})
    }
    fn parsed(value: serde_json::Value) -> Result<Verified, String> {
        let bytes = serde_json::to_vec(&value).unwrap();
        let value = serde_json::from_slice(&bytes).map_err(|_| "invalid")?;
        validate(value, &bytes, "0.2.0")
    }
    #[test]
    fn exact_target_filemap_bounds_and_compatibility() {
        let good = manifest();
        assert!(parsed(good.clone()).is_ok());
        for (key, value) in [
            ("version", json!("0.1.0")),
            ("origin", json!("https://foreign.test")),
            ("platform", json!("windows-x86_64")),
            ("asset_size", json!(MAX_ASSET + 1)),
            ("schema", json!(2)),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(parsed(bad).is_err());
        }
        let mut bad = good.clone();
        bad["files"]["extra.py"] = bad["files"]["office_server.py"].clone();
        assert!(parsed(bad).is_err());
        let mut bad = good.clone();
        bad["compatibility"]["schema_policy"] = json!("migrate");
        assert!(parsed(bad).is_err());
        let mut bad = good;
        bad["files"]["office_server.py"]["sha256"] = json!("G".repeat(64));
        assert!(parsed(bad).is_err());
    }
    #[test]
    fn unsigned_or_tampered_metadata_never_constructs_trusted_descriptor() {
        let bytes = serde_json::to_vec(&manifest()).unwrap();
        assert!(verify(&bytes, "invalid", PUBLIC_KEY, "0.2.0").is_err());
        assert!(verify(&vec![0; MAX_MANIFEST + 1], "", PUBLIC_KEY, "0.2.0").is_err());
    }
    #[test]
    fn existing_release_signature_covers_exact_bytes_and_trusted_version() {
        let key="dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEI4QThEMEEyOUFCRUI4RDcKUldUWHVMNmFvdENvdU5hY3hYQmZnL1BRSVJOeGZYVmxZYi9BREcwRWlSeVdzSmVKaGtzKzZZQ3IK";
        let sig="dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVUWHVMNmFvdENvdUxmRm5QMEtpZ2dRWCtGRzFtM25NWVBTVmNqTkdscFVRaTh3ajE3cVJIRGhIQVh1VU9OZTZQSU1jQW0xaFlUR3AyT0F3c3RDTGNDcG9HbXhRVmdKZUFrPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk0NjE0MjY3CWZpbGU6cGF5bG9hZC5iaW4JdmVyc2lvbjowLjIuMApmbHRrb3VDQ3RLcVJON1VPSE8xcHBwZ1BSOFV6dzA2R05ld1BIWGlKNmFwVUhsTDBJYURBRGUxcU92SVVQSGJyL0NQN0s5a21UbFJXNGhPL2ROeTVEQT09Cg==";
        let bytes = b"henia update payload 0.2.0\n";
        assert!(signature(bytes, sig, key, "0.2.0").is_ok());
        assert!(signature(bytes, sig, key, "0.3.0").is_err());
        assert!(signature(b"tampered", sig, key, "0.2.0").is_err());
        assert!(verify(bytes, sig, key, "0.2.0").is_err());
    }
    #[test]
    #[ignore = "requires the frozen signed release package in HENIA_TEST_OFFICE_PACKAGE"]
    fn frozen_release_module_uses_the_production_key_and_asset_digest() {
        let dir = std::path::PathBuf::from(
            std::env::var_os("HENIA_TEST_OFFICE_PACKAGE").expect("release package directory"),
        );
        let bytes = std::fs::read(dir.join(MANIFEST_NAME)).unwrap();
        let signed = std::fs::read_to_string(dir.join(format!("{MANIFEST_NAME}.sig"))).unwrap();
        let verified = verify(&bytes, &signed, PUBLIC_KEY, env!("CARGO_PKG_VERSION")).unwrap();
        let asset = std::fs::read(dir.join(ASSET_NAME)).unwrap();
        assert!(verified.matches_asset(&asset));
        assert_eq!(verified.version(), env!("CARGO_PKG_VERSION"));
    }
}
