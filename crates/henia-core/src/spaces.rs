//! Browser-authenticated execution environments. No cookies or provider credentials
//! leave the browser profile. Project copies are a separate concept (`workspace`).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use tokio::sync::broadcast;

use henia_protocol::{
    BrowserInput, Command, Event, ResponseData, Space, SpaceProject, SpaceSession,
    SpaceSessionEvent,
};
use serde_json::{json, Value};

use crate::app::Shared;
use crate::browser::{self, Cdp};
use crate::store::Store;

const PROFILES: &str = "execution_spaces";

fn native_session_id(path: &str) -> Option<String> {
    let file = path.rsplit(['/', '\\']).next()?.strip_suffix(".jsonl")?;
    let suffix = file.get(file.len().checked_sub(36)?..)?;
    uuid::Uuid::parse_str(suffix).ok().map(|id| id.to_string())
}

pub(crate) struct Spaces {
    running: tokio::sync::Mutex<HashMap<String, Runtime>>,
    // Workspace RPC replies must not compete with screencast frames in Shared.events.
    runtime_events: broadcast::Sender<Event>,
}

impl Default for Spaces {
    fn default() -> Self {
        let (runtime_events, _) = broadcast::channel(256);
        Self {
            running: tokio::sync::Mutex::new(HashMap::new()),
            runtime_events,
        }
    }
}

fn publish_runtime(
    events: &broadcast::Sender<(String, Event)>,
    runtime_events: &broadcast::Sender<Event>,
    event: Event,
) {
    let _ = runtime_events.send(event.clone());
    let _ = events.send((String::new(), event));
}

fn close_runtime_channels(
    events: &broadcast::Sender<(String, Event)>,
    runtime_events: &broadcast::Sender<Event>,
    channels: &Mutex<HashSet<String>>,
    space_id: &str,
) {
    let lost: Vec<_> = crate::lock(channels).drain().collect();
    for connection_id in lost {
        publish_runtime(
            events,
            runtime_events,
            Event::SpaceCoreClosed {
                space_id: space_id.into(),
                connection_id,
                code: 1012,
            },
        );
    }
}

fn accept_runtime_event(channels: &Mutex<HashSet<String>>, event: &Event) -> bool {
    let mut channels = crate::lock(channels);
    match event {
        Event::SpaceCoreMessage { connection_id, .. } => channels.contains(connection_id),
        Event::SpaceCoreClosed { connection_id, .. } => channels.remove(connection_id),
        _ => false,
    }
}

async fn enable_cdp(cdp: &Cdp) -> Result<(), String> {
    cdp.call("Page.enable", json!({})).await?;
    cdp.call("Runtime.enable", json!({})).await?;
    cdp.call("Runtime.addBinding", json!({"name":"__heniaTerminalEvent"}))
        .await?;
    cdp.call("Runtime.addBinding", json!({"name":"__heniaCoreEvent"}))
        .await?;
    cdp.call(
        "Page.startScreencast",
        json!({"format":"jpeg","quality":75}),
    )
    .await?;
    Ok(())
}

async fn fresh_frame(cdp: &Cdp, space_id: &str) -> Result<Event, String> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        let size = cdp.eval("({width:innerWidth,height:innerHeight})").await?;
        let shot = cdp
            .call(
                "Page.captureScreenshot",
                json!({"format":"jpeg","quality":75,"captureBeyondViewport":false}),
            )
            .await?;
        let frame = shot["data"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or("The workspace browser returned no image.")?;
        let width = size["width"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("The workspace viewport has no width.")?;
        let height = size["height"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("The workspace viewport has no height.")?;
        Ok(Event::SpaceFrame {
            space_id: space_id.into(),
            frame: frame.into(),
            width: width as u32,
            height: height as u32,
        })
    })
    .await
    .map_err(|_| "The workspace browser did not provide a preview in time.".to_string())?
}

async fn restore_cdp(previous: &Cdp) -> Result<Arc<Cdp>, String> {
    let cdp = previous.reconnect().await?;
    enable_cdp(&cdp).await?;
    // Replies while DevTools was disconnected cannot be recovered. Invalidate only
    // the transport sockets, without reloading the page or stopping the Office core.
    cdp.eval("(()=>{const sockets=window.__heniaCoreSockets;if(sockets){for(const [cid,entry] of sockets){sockets.delete(cid);entry.ws.close();}}return true;})()").await?;
    Ok(cdp)
}

async fn reattach(runtime: &mut Runtime) -> Result<Arc<Cdp>, String> {
    let cdp = restore_cdp(&runtime.cdp).await?;
    runtime.cdp = cdp.clone();
    Ok(cdp)
}

struct Runtime {
    channels: Arc<Mutex<HashSet<String>>>,
    _child: tokio::process::Child,
    cdp: Arc<Cdp>,
    profile_arg: String,
}

pub(crate) fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())
}

pub(super) fn site_url(value: &str) -> Result<String, String> {
    let mut url = reqwest::Url::parse(value.trim())
        .map_err(|_| "Enter the full workspace URL, starting with https://.")?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if url.scheme() != "https" && !(local && url.scheme() == "http") {
        return Err("A workspace needs HTTPS (HTTP is allowed only on this computer).".into());
    }
    if url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
    {
        return Err("Use a workspace URL without credentials or access tokens.".into());
    }
    url.set_fragment(None);
    Ok(url.to_string())
}

pub(super) fn profiles(store: &Store) -> Result<Vec<Space>, String> {
    Ok(store.json_setting(PROFILES)?.unwrap_or_default())
}

pub(super) fn profile(store: &Store, id: &str) -> Result<Space, String> {
    if !valid_id(id) {
        return Err("Invalid workspace id.".into());
    }
    profiles(store)?
        .into_iter()
        .find(|s| s.id == id)
        .ok_or_else(|| "This workspace no longer exists.".into())
}

/// The projects of the platform, without the ones Henia keeps there for its own terminals.
fn listed_projects(data: &Value, status: Option<&Value>) -> Result<Vec<SpaceProject>, String> {
    data.as_array()
        .ok_or("The service returned an invalid project list.")?
        .iter()
        .filter(|project| {
            !project["name"]
                .as_str()
                .is_some_and(crate::space_runtime::own_project)
        })
        .map(|project| {
            let name = project["name"].as_str().ok_or("A project has no name.")?;
            let id = match &project["id"] {
                Value::String(id) => id.clone(),
                Value::Number(id) => id.to_string(),
                _ => return Err("A project has no id.".into()),
            };
            let path = status
                .and_then(|s| s["projects"].as_array())
                .and_then(|projects| projects.iter().find(|p| p["name"].as_str() == Some(name)))
                .and_then(|p| p["path"].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!(
                        "{}/projects/{name}",
                        status.and_then(|s| s["root"].as_str()).unwrap_or("~")
                    )
                });
            Ok(SpaceProject {
                id,
                name: name.into(),
                repo: project["repo"].as_str().map(str::to_owned),
                path,
            })
        })
        .collect()
}

fn save(store: &Store, mut space: Space) -> Result<Space, String> {
    if space.id.is_empty() {
        space.id = crate::new_id();
    }
    if !valid_id(&space.id) {
        return Err("Invalid workspace id.".into());
    }
    space.name = space.name.trim().to_string();
    if space.name.is_empty() || space.name.len() > 120 {
        return Err("Give the workspace a name (up to 120 characters).".into());
    }
    space.url = match space.adapter.as_str() {
        "web_platform" | "browser_runtime" => site_url(&space.url)?,
        crate::ssh_space::ADAPTER => crate::ssh_space::address(&space.url)?,
        _ => return Err("This workspace adapter is not installed.".into()),
    };
    let mut all = profiles(store)?;
    if let Some(old) = all.iter().find(|s| s.id == space.id) {
        // A connection's identity owns its browser profile. Changing its address would
        // otherwise keep sessions and credentials under a different service.
        if old.url != space.url || old.adapter != space.adapter {
            return Err("Add a separate workspace to connect to another address.".into());
        }
        space.projects = old.projects.clone();
        space.engines = old.engines.clone();
        space.runtime_url = old.runtime_url.clone();
    } else {
        space.projects.clear();
        space.engines.clear();
        space.runtime_url = None;
    }
    space.connected = false;
    space.error = None;
    all.retain(|s| s.id != space.id);
    all.push(space.clone());
    store.set_json_setting(PROFILES, &all)?;
    Ok(space)
}

/// Writes a space as it is now in place of the stored one, unless it was deleted.
pub(super) fn keep(store: &Store, space: Space) -> Result<(), String> {
    let mut all = profiles(store)?;
    let stored = all
        .iter_mut()
        .find(|s| s.id == space.id)
        .ok_or("This workspace no longer exists.")?;
    *stored = space;
    store.set_json_setting(PROFILES, &all)
}

impl Spaces {
    /// Something of a core that is not reached through a browser.
    pub(super) fn publish(&self, shared: &Shared, event: Event) {
        publish_runtime(&shared.events, &self.runtime_events, event);
    }

    pub(super) async fn open(
        &self,
        shared: &Arc<Shared>,
        space: &Space,
    ) -> Result<Arc<Cdp>, String> {
        if space.adapter == crate::ssh_space::ADAPTER {
            return Err("A server reached over ssh has no page to open.".into());
        }
        let mut running = self.running.lock().await;
        if let Some(runtime) = running.get_mut(&space.id) {
            if runtime.cdp.closed.load(Ordering::Acquire) {
                return Box::pin(reattach(runtime)).await;
            }
            return Ok(runtime.cdp.clone());
        }
        if running.len() >= 4 {
            return Err(
                "Four workspace browsers are already open. Close one before opening another."
                    .into(),
            );
        }
        let exe = browser::find(&shared.data_dir)
            .ok_or("Install Chrome or Edge, or download Chromium in Henia's browser settings.")?;
        let path = shared.data_dir.join("space-profiles").join(&space.id);
        let (child, port, profile_arg) =
            browser::launch(&exe, &path, &format!("workspace {}", space.name), &[]).await?;
        let channels = Arc::new(Mutex::new(HashSet::<String>::new()));
        let setup = async {
            let socket = browser::page_socket(port).await?;
            let events = shared.events.clone();
            let id = space.id.clone();
            let active_channels = channels.clone();
            let runtime_events = self.runtime_events.clone();
            let runtime_diagnostics = shared.diagnostics.clone();
            let cdp = Cdp::connect(&socket, move |cdp, method, params| {
                if method == "Henia.disconnected" {
                    eprintln!(
                        "henia-core: workspace {id}: {}",
                        params["reason"].as_str().unwrap_or("DevTools disconnected")
                    );
                    close_runtime_channels(&events, &runtime_events, &active_channels, &id);
                } else if method == "Runtime.executionContextsCleared" {
                    close_runtime_channels(&events, &runtime_events, &active_channels, &id);
                } else if method == "Page.screencastFrame" {
                    cdp.send(
                        "Page.screencastFrameAck",
                        json!({"sessionId":params["sessionId"]}),
                    );
                    let _ = events.send((
                        String::new(),
                        Event::SpaceFrame {
                            space_id: id.clone(),
                            frame: params["data"].as_str().unwrap_or_default().to_string(),
                            width: params["metadata"]["deviceWidth"].as_f64().unwrap_or(0.0) as u32,
                            height: params["metadata"]["deviceHeight"].as_f64().unwrap_or(0.0)
                                as u32,
                        },
                    ));
                } else if method == "Runtime.bindingCalled" && params["name"] == "__heniaCoreEvent"
                {
                    if let Some(payload) = params["payload"].as_str() {
                        if crate::space_runtime::diagnostic_event(payload, &runtime_diagnostics) {
                            return;
                        }
                    }
                    if let Some(event) = params["payload"]
                        .as_str()
                        .and_then(|payload| crate::space_runtime::event(payload, &id))
                    {
                        if accept_runtime_event(&active_channels, &event) {
                            publish_runtime(&events, &runtime_events, event);
                        }
                    }
                } else if method == "Runtime.bindingCalled"
                    && params["name"] == "__heniaTerminalEvent"
                {
                    if let Some(payload) = params["payload"].as_str().filter(|s| s.len() <= 262144)
                    {
                        if let Ok(value) = serde_json::from_str::<Value>(payload) {
                            if let Some(project_id) =
                                value["project_id"].as_str().filter(|s| s.len() <= 128)
                            {
                                let event = if let Some(data) = value["data"].as_str() {
                                    Some(Event::SpaceTerminalData {
                                        space_id: id.clone(),
                                        project_id: project_id.into(),
                                        data: data.into(),
                                    })
                                } else {
                                    value["code"]
                                        .as_u64()
                                        .map(|code| Event::SpaceTerminalClosed {
                                            space_id: id.clone(),
                                            project_id: project_id.into(),
                                            code: code as u32,
                                        })
                                };
                                if let Some(event) = event {
                                    let _ = events.send((String::new(), event));
                                }
                            }
                        }
                    }
                }
            })
            .await?;
            enable_cdp(&cdp).await?;
            cdp.call("Page.navigate", json!({"url":space.url})).await?;
            Ok::<_, String>(cdp)
        }
        .await;
        match setup {
            Ok(cdp) => {
                running.insert(
                    space.id.clone(),
                    Runtime {
                        channels,
                        _child: child,
                        cdp: cdp.clone(),
                        profile_arg,
                    },
                );
                Ok(cdp)
            }
            Err(error) => {
                browser::stop_profile(&profile_arg).await;
                Err(error)
            }
        }
    }

    pub(super) fn subscribe_runtime(&self) -> broadcast::Receiver<Event> {
        self.runtime_events.subscribe()
    }

    pub(super) async fn track_runtime(&self, space: &str, connection: &str) -> Result<(), String> {
        let running = self.running.lock().await;
        let runtime = running.get(space).ok_or("Open the workspace first.")?;
        if runtime.cdp.closed.load(Ordering::Acquire) {
            return Err("The workspace DevTools connection closed. Reconnect the runtime.".into());
        }
        crate::lock(&runtime.channels).insert(connection.into());
        Ok(())
    }

    pub(super) async fn runtime_active(
        &self,
        space: &str,
        connection: &str,
        cdp: &Arc<Cdp>,
    ) -> bool {
        let running = self.running.lock().await;
        running.get(space).is_some_and(|runtime| {
            Arc::ptr_eq(&runtime.cdp, cdp)
                && !cdp.closed.load(Ordering::Acquire)
                && crate::lock(&runtime.channels).contains(connection)
        })
    }

    pub(super) async fn untrack_runtime(&self, space: &str, connection: &str) {
        if let Some(runtime) = self.running.lock().await.get(space) {
            crate::lock(&runtime.channels).remove(connection);
        }
    }

    pub(super) async fn close_runtime(&self, shared: &Shared, space: &str, connection: &str) {
        let running = self.running.lock().await;
        if let Some(runtime) = running.get(space) {
            if crate::lock(&runtime.channels).remove(connection) {
                publish_runtime(
                    &shared.events,
                    &self.runtime_events,
                    Event::SpaceCoreClosed {
                        space_id: space.into(),
                        connection_id: connection.into(),
                        code: 1000,
                    },
                );
            }
        }
    }

    pub(super) async fn cdp(&self, id: &str) -> Result<Arc<Cdp>, String> {
        let mut running = self.running.lock().await;
        let runtime = running
            .get_mut(id)
            .ok_or("Open the workspace and sign in first.")?;
        if runtime.cdp.closed.load(Ordering::Acquire) {
            return Box::pin(reattach(runtime)).await;
        }
        Ok(runtime.cdp.clone())
    }

    async fn stop(&self, id: &str) {
        if let Some(runtime) = self.running.lock().await.remove(id) {
            browser::stop_profile(&runtime.profile_arg).await;
        }
    }

    pub(super) async fn existing_cdp(&self, id: &str) -> Option<Arc<Cdp>> {
        let running = self.running.lock().await;
        running
            .get(id)
            .filter(|runtime| !runtime.cdp.closed.load(Ordering::Acquire))
            .map(|runtime| runtime.cdp.clone())
    }

    /// Only fixed, read-only service endpoints. Fetch runs inside the signed-in page;
    /// Rust never retrieves a cookie or repeats a request outside the browser.
    pub(super) async fn get(&self, space: &Space, path: &str) -> Result<Value, String> {
        let cdp = self.cdp(&space.id).await?;
        let origin = browser::origin(&space.url).ok_or("Invalid workspace address.")?;
        let expression = format!(
            "(async()=>{{const origin={};for(let n=0;n<40&&location.origin!==origin;n++)await new Promise(r=>setTimeout(r,50));if(location.origin!==origin)throw Error('Finish signing in to the workspace first.');const r=await fetch({},{{credentials:'same-origin',headers:{{'X-WP':'1'}}}});if(r.status===401||r.status===403)throw Error('Sign in to the workspace again.');if(!r.ok)throw Error('Workspace request failed ('+r.status+').');return await r.json();}})()",
            json!(origin), json!(path));
        cdp.eval(&expression).await
    }
}

async fn input(cdp: &Cdp, input: BrowserInput) -> Result<(), String> {
    match input {
        BrowserInput::Navigate { url } => {
            cdp.call("Page.navigate", json!({"url":site_url(&url)?}))
                .await?;
        }
        BrowserInput::Click { x, y } => {
            if !x.is_finite() || !y.is_finite() || x < 0.0 || y < 0.0 {
                return Err("Invalid browser coordinates.".into());
            }
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({"type":"mousePressed","x":x,"y":y,"button":"left","clickCount":1}),
            )
            .await?;
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({"type":"mouseReleased","x":x,"y":y,"button":"left","clickCount":1}),
            )
            .await?;
        }
        BrowserInput::Scroll { x, y, delta_y } => {
            cdp.call(
                "Input.dispatchMouseEvent",
                json!({"type":"mouseWheel","x":x,"y":y,"deltaX":0,"deltaY":delta_y}),
            )
            .await?;
        }
        BrowserInput::Text { text } => {
            cdp.call("Input.insertText", json!({"text":text})).await?;
        }
        BrowserInput::Key { key } => {
            let (code, text) = browser::key_code(&key).ok_or("Unsupported browser key.")?;
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({"type":"keyDown","key":key,"windowsVirtualKeyCode":code,"text":text}),
            )
            .await?;
            cdp.call(
                "Input.dispatchKeyEvent",
                json!({"type":"keyUp","key":key,"windowsVirtualKeyCode":code}),
            )
            .await?;
        }
        BrowserInput::Back => {
            cdp.eval("history.back()").await?;
        }
        BrowserInput::Reload => {
            cdp.call("Page.reload", json!({})).await?;
        }
    }
    Ok(())
}

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let lifecycle_id = match &command {
        Command::DeleteSpace { space_id } | Command::CloseSpace { space_id } => {
            Some(space_id.clone())
        }
        Command::SaveSpace { space } if !space.id.is_empty() => Some(space.id.clone()),
        _ => None,
    };
    if let Some(id) = lifecycle_id {
        let updates = shared.office_updates.clone();
        let admission = shared.clone();
        let admission_id = id.clone();
        let shared = shared.clone();
        return updates
            .lifecycle(
                id,
                move || {
                    crate::office_update::require_clean_profile(&admission.store, &admission_id)
                },
                async move { run_inner(&shared, command).await },
            )
            .await;
    }
    run_inner(shared, command).await
}

/// What differs for a server reached over ssh. Gives the command back when it is not about
/// one.
async fn over_ssh(
    shared: &Arc<Shared>,
    command: Command,
) -> Result<Result<ResponseData, String>, Box<Command>> {
    use crate::ssh_space;
    let command = match command {
        Command::ListSshHosts => {
            return Ok(Ok(ResponseData::SshHosts {
                hosts: ssh_space::list().await,
            }))
        }
        Command::CheckSshHost { host } => {
            return Ok(Ok(ResponseData::SshCheck {
                check: ssh_space::check(&host).await,
            }))
        }
        Command::SshServer { space_id, action } => {
            return Ok(ssh_space::run(shared, &space_id, action).await)
        }
        other => other,
    };
    let id = match &command {
        Command::ConnectSpaceRuntime { space_id, .. }
        | Command::SpaceFiles { space_id, .. }
        | Command::SpaceEdit { space_id, .. }
        | Command::OpenSpaceRuntime { space_id, .. }
        | Command::CloseSpaceRuntime { space_id, .. }
        | Command::SpaceCoreSend { space_id, .. }
        | Command::OpenSpace { space_id }
        | Command::CloseSpace { space_id }
        | Command::RefreshSpace { space_id }
        | Command::RefreshSpaceProjects { space_id }
        | Command::ListSpaceSessions { space_id }
        | Command::SpaceInput { space_id, .. }
        | Command::SetSpaceViewport { space_id, .. }
        | Command::OpenSpaceTerminal { space_id, .. }
        | Command::WriteSpaceTerminal { space_id, .. }
        | Command::ResizeSpaceTerminal { space_id, .. }
        | Command::GetSpaceSessionEvents { space_id, .. } => space_id.clone(),
        _ => return Err(Box::new(command)),
    };
    let Ok(space) = profile(&shared.store, &id) else {
        return Err(Box::new(command));
    };
    if space.adapter != ssh_space::ADAPTER {
        return Err(Box::new(command));
    }
    Ok(match command {
        Command::ConnectSpaceRuntime { .. } | Command::RefreshSpace { .. } => {
            ssh_space::connect(shared, &id)
                .await
                .map(|space| ResponseData::Space { space })
        }
        Command::OpenSpace { .. } | Command::RefreshSpaceProjects { .. } => {
            Ok(ResponseData::Space { space })
        }
        Command::ListSpaceSessions { .. } => Ok(ResponseData::SpaceSessions {
            sessions: Vec::new(),
        }),
        Command::CloseSpace { .. } => {
            shared.servers.close(&id);
            Ok(ResponseData::Ok)
        }
        command @ (Command::SpaceFiles { .. }
        | Command::SpaceEdit { .. }
        | Command::OpenSpaceRuntime { .. }
        | Command::CloseSpaceRuntime { .. }
        | Command::SpaceCoreSend { .. }) => crate::space_runtime::run(shared, command).await,
        _ => Err("A server reached over ssh has no such page.".into()),
    })
}

async fn run_inner(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let command = match over_ssh(shared, command).await {
        Ok(done) => return done,
        Err(command) => *command,
    };
    if matches!(
        &command,
        Command::ConnectSpaceRuntime { .. }
            | Command::SpaceFiles { .. }
            | Command::SpaceEdit { .. }
            | Command::OpenSpaceRuntime { .. }
            | Command::CloseSpaceRuntime { .. }
            | Command::SpaceCoreSend { .. }
    ) {
        return crate::space_runtime::run(shared, command).await;
    }
    let spaces = &shared.spaces;
    let store = &shared.store;
    match command {
        Command::ListSpaces => {
            let mut all = profiles(store)?;
            for space in &mut all {
                space.connected = false;
            }
            Ok(ResponseData::Spaces { spaces: all })
        }
        Command::SaveSpace { space } => {
            let space = save(store, space)?;
            if space.adapter == crate::ssh_space::ADAPTER {
                // Rules reach a server that is away when it is connected next.
                if space.runtime_url.is_some() {
                    let _ = crate::ssh_space::sync_policy(shared, &space).await;
                }
                return Ok(ResponseData::Space { space });
            }
            if let (Some(url), Some(token)) = (
                space.runtime_url.as_deref(),
                shared.secrets.get(&crate::space_runtime::key(&space.id)),
            ) {
                if let Ok(cdp) = spaces.cdp(&space.id).await {
                    crate::space_runtime::sync_policy(&cdp, &space, url, &token).await?;
                }
            }
            Ok(ResponseData::Space { space })
        }
        Command::DeleteSpace { space_id } => {
            profile(store, &space_id)?;
            spaces.stop(&space_id).await;
            shared.servers.close(&space_id);
            shared
                .secrets
                .set(&crate::space_runtime::key(&space_id), None)?;
            let mut all = profiles(store)?;
            all.retain(|s| s.id != space_id);
            store.set_json_setting(PROFILES, &all)?;
            // Keep the browser profile on disk: deleting cookies is a separate user action.
            // No project files in either environment are removed here.
            Ok(ResponseData::Ok)
        }
        Command::OpenSpace { space_id } => {
            let space = profile(store, &space_id)?;
            let cdp = spaces.open(shared, &space).await?;
            let frame = fresh_frame(&cdp, &space_id).await?;
            let _ = shared.events.send((String::new(), frame));
            Ok(ResponseData::Space { space })
        }
        Command::CloseSpace { space_id } => {
            profile(store, &space_id)?;
            spaces.stop(&space_id).await;
            Ok(ResponseData::Ok)
        }
        Command::RefreshSpaceProjects { space_id } => {
            let space = profile(store, &space_id)?;
            if space.adapter != "web_platform" || space.runtime_url.is_none() {
                return Err("Connect the Office workspace first.".into());
            }
            let data = spaces.get(&space, "/api/projects").await?;
            let status = crate::space_runtime::project_status(shared, &space).await?;
            let projects = listed_projects(&data, Some(&status))?;
            let mut current = profile(store, &space_id)?;
            if current.url != space.url || current.runtime_url != space.runtime_url {
                return Err("The workspace connection changed.".into());
            }
            if current.projects.len() != projects.len()
                || current.projects.iter().zip(&projects).any(|(a, b)| {
                    a.id != b.id || a.name != b.name || a.path != b.path || a.repo != b.repo
                })
            {
                current.projects = projects;
                let mut all = profiles(store)?;
                all.retain(|s| s.id != space_id);
                all.push(current.clone());
                store.set_json_setting(PROFILES, &all)?;
            }
            Ok(ResponseData::Space { space: current })
        }
        Command::RefreshSpace { space_id } => {
            let mut space = profile(store, &space_id)?;
            if space.adapter == "browser_runtime" {
                let url = space
                    .runtime_url
                    .ok_or("Connect the workspace runtime first.")?;
                let token = shared
                    .secrets
                    .get(&crate::space_runtime::key(&space_id))
                    .ok_or("Enter the workspace connection key again.")?;
                return crate::space_runtime::run(
                    shared,
                    Command::ConnectSpaceRuntime {
                        space_id,
                        url,
                        token,
                        restart: false,
                    },
                )
                .await;
            }
            let data = spaces.get(&space, "/api/projects").await?;
            space.projects = listed_projects(&data, None)?;
            space.connected = true;
            space.error = None;
            let mut all = profiles(store)?;
            all.retain(|s| s.id != space.id);
            all.push(space.clone());
            store.set_json_setting(PROFILES, &all)?;
            if let Some(url) = space.runtime_url.clone() {
                let token = shared
                    .secrets
                    .get(&crate::space_runtime::key(&space_id))
                    .ok_or("Enter the workspace connection key again.")?;
                return crate::space_runtime::run(
                    shared,
                    Command::ConnectSpaceRuntime {
                        space_id,
                        url,
                        token,
                        restart: false,
                    },
                )
                .await;
            }
            Ok(ResponseData::Space { space })
        }
        Command::SpaceInput {
            space_id,
            input: event,
        } => {
            profile(store, &space_id)?;
            let cdp = spaces.cdp(&space_id).await?;
            input(&cdp, event).await?;
            Ok(ResponseData::Ok)
        }
        Command::SetSpaceViewport {
            space_id,
            width,
            height,
        } => {
            profile(store, &space_id)?;
            if !(240..=7680).contains(&width) || !(160..=4320).contains(&height) {
                return Err("Invalid browser size.".into());
            }
            spaces
                .cdp(&space_id)
                .await?
                .call(
                    "Emulation.setDeviceMetricsOverride",
                    json!({"width":width,"height":height,"deviceScaleFactor":1,"mobile":false}),
                )
                .await?;
            Ok(ResponseData::Ok)
        }
        Command::ListSpaceSessions { space_id } => {
            let space = profile(store, &space_id)?;
            let data = spaces.get(&space, "/api/sessions").await?;
            let list = data
                .as_array()
                .ok_or("The service returned an invalid session list.")?;
            let mut sessions = Vec::new();
            for s in list {
                let id = match &s["id"] {
                    Value::String(id) => id.clone(),
                    Value::Number(id) => id.to_string(),
                    _ => continue,
                };
                sessions.push(SpaceSession {
                    id,
                    native_id: s["path"].as_str().and_then(native_session_id),
                    project: s["project"].as_str().unwrap_or_default().into(),
                    cwd: s["cwd"].as_str().unwrap_or_default().into(),
                    tool: s["tool"].as_str().unwrap_or_default().into(),
                    title: s["title"].as_str().unwrap_or_default().into(),
                    started: s["started"].as_f64().unwrap_or_default(),
                    last: s["last"].as_f64().unwrap_or_default(),
                });
            }
            Ok(ResponseData::SpaceSessions { sessions })
        }
        Command::OpenSpaceTerminal {
            space_id,
            project_id,
        } => {
            let space = profile(store, &space_id)?;
            let project = space
                .projects
                .iter()
                .find(|p| p.id == project_id)
                .ok_or("Refresh the workspace project list first.")?;
            let cdp = spaces.cdp(&space_id).await?;
            let origin = browser::origin(&space.url).ok_or("Invalid workspace address.")?;
            let expression = format!(
                r#"(async()=>{{
                if(location.origin!=={})throw Error('Sign in to the workspace first.');
                const id={}, name={};
                const map=window.__heniaTerminals||(window.__heniaTerminals=new Map());
                if(map.has(id)){{const old=map.get(id);if(old.readyState===1){{if(old.__heniaBuffer)window.__heniaTerminalEvent(JSON.stringify({{project_id:id,data:old.__heniaBuffer}}));return true;}}if(old.readyState===0)throw Error('The terminal is still connecting.');map.delete(id);}}
                while(map.size>=4){{const key=map.keys().next().value;map.get(key).close();map.delete(key);}}
                const ws=new WebSocket((location.protocol==='https:'?'wss://':'ws://')+location.host+'/ws/term/'+encodeURIComponent(name)+'?cols=120&rows=36');
                ws.binaryType='arraybuffer';map.set(id,ws);const decoder=new TextDecoder();
                ws.__heniaBuffer='';ws.onmessage=e=>{{const data=typeof e.data==='string'?e.data:decoder.decode(e.data,{{stream:true}});ws.__heniaBuffer=(ws.__heniaBuffer+data).slice(-131072);for(let i=0;i<data.length;i+=16000)window.__heniaTerminalEvent(JSON.stringify({{project_id:id,data:data.slice(i,i+16000)}}));}};
                ws.onclose=e=>window.__heniaTerminalEvent(JSON.stringify({{project_id:id,code:e.code}}));
                await new Promise((resolve,reject)=>{{const timer=setTimeout(()=>{{ws.close();reject(Error('The terminal did not connect.'));}},10000);ws.onopen=()=>{{clearTimeout(timer);resolve();}};ws.onerror=()=>{{clearTimeout(timer);reject(Error('The terminal connection failed.'));}};}});return true;
            }})()"#,
                json!(origin),
                json!(project_id),
                json!(project.name)
            );
            cdp.eval(&expression).await?;
            Ok(ResponseData::Ok)
        }
        Command::WriteSpaceTerminal {
            space_id,
            project_id,
            data,
        } => {
            let space = profile(store, &space_id)?;
            if !space.projects.iter().any(|p| p.id == project_id) || data.len() > 65536 {
                return Err("Invalid terminal input.".into());
            }
            let origin = browser::origin(&space.url).ok_or("Invalid workspace address.")?;
            let expression = format!("(()=>{{if(location.origin!=={})throw Error('Sign in to the workspace first.');const ws=window.__heniaTerminals?.get({});if(!ws||ws.readyState!==1)throw Error('Reconnect the terminal before typing.');ws.send(new TextEncoder().encode({}));return true;}})()", json!(origin), json!(project_id), json!(data));
            spaces.cdp(&space_id).await?.eval(&expression).await?;
            Ok(ResponseData::Ok)
        }
        Command::ResizeSpaceTerminal {
            space_id,
            project_id,
            cols,
            rows,
        } => {
            let space = profile(store, &space_id)?;
            if !space.projects.iter().any(|p| p.id == project_id)
                || !(20..=400).contains(&cols)
                || !(5..=200).contains(&rows)
            {
                return Err("Invalid terminal dimensions.".into());
            }
            let origin = browser::origin(&space.url).ok_or("Invalid workspace address.")?;
            let expression = format!("(()=>{{if(location.origin!=={})throw Error('Sign in to the workspace first.');const ws=window.__heniaTerminals?.get({});if(ws?.readyState===1)ws.send(JSON.stringify({{resize:[{},{}]}}));return true;}})()", json!(origin), json!(project_id), cols, rows);
            spaces.cdp(&space_id).await?.eval(&expression).await?;
            Ok(ResponseData::Ok)
        }
        Command::GetSpaceSessionEvents {
            space_id,
            remote_id,
            after,
        } => {
            let space = profile(store, &space_id)?;
            if remote_id.is_empty() || !remote_id.bytes().all(|c| c.is_ascii_digit()) {
                return Err("Invalid remote session id.".into());
            }
            let data = spaces
                .get(
                    &space,
                    &format!("/api/sessions/{remote_id}/events?after={after}&limit=500"),
                )
                .await?;
            let list = data["events"]
                .as_array()
                .ok_or("The service returned invalid session events.")?;
            let events = list
                .iter()
                .map(|e| SpaceSessionEvent {
                    id: e["id"].as_u64().unwrap_or_default(),
                    ts: e["ts"].as_f64().unwrap_or_default(),
                    role: e["role"].as_str().unwrap_or_default().into(),
                    kind: e["kind"].as_str().unwrap_or_default().into(),
                    text: e["text"].as_str().unwrap_or_default().into(),
                    tool: e["tool"].as_str().map(str::to_string),
                    tin: e["tin"].as_u64().unwrap_or_default(),
                    tout: e["tout"].as_u64().unwrap_or_default(),
                })
                .collect();
            Ok(ResponseData::SpaceSessionEvents { events })
        }
        _ => Err("Not a workspace connection command.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refreshed_project_catalog_keeps_platform_ids_and_resolves_new_paths() {
        let data = json!([{"id":1,"name":"alpha"},{"id":"new-id","name":"beta","repo":"https://example.test/beta"}]);
        let status =
            json!({"root":"/home/dev","projects":[{"name":"alpha","path":"/custom/alpha"}]});
        let projects = listed_projects(&data, Some(&status)).unwrap();
        assert_eq!(projects[0].path, "/custom/alpha");
        assert_eq!(projects[1].id, "new-id");
        assert_eq!(projects[1].path, "/home/dev/projects/beta");
        assert_eq!(
            projects[1].repo.as_deref(),
            Some("https://example.test/beta")
        );
        assert_eq!(
            listed_projects(&data, None).unwrap()[0].path,
            "~/projects/alpha"
        );
        assert!(listed_projects(&json!({}), Some(&status)).is_err());
        let own = json!([
            {"id":1,"name":format!("henia-connect-{}", "a".repeat(32))},
            {"id":2,"name":format!("henia-office-service-{}", "b".repeat(32))},
            {"id":3,"name":"henia-connect-notes"}
        ]);
        let names = listed_projects(&own, None).unwrap();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].name, "henia-connect-notes");
    }

    #[tokio::test]
    async fn updater_admission_protects_close_delete_and_profile_edits() {
        let data = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let shared = app.shared();
        let id = crate::new_id();
        let space = Space {
            id: id.clone(),
            name: "Owned updater fixture".into(),
            adapter: "web_platform".into(),
            url: "https://example.test/".into(),
            projects: vec![],
            engines: vec![],
            connected: false,
            error: None,
            policy: Default::default(),
            runtime_url: None,
        };
        app.handle(Command::SaveSpace {
            space: space.clone(),
        })
        .await
        .unwrap();
        let (release, wait) = tokio::sync::oneshot::channel();
        shared
            .office_updates
            .check(
                id.clone(),
                Arc::new(|_| {}),
                || Ok(()),
                |_| async move {
                    let _ = wait.await;
                    (henia_protocol::SpaceRuntimeUpdateState::Current, None, None)
                },
            )
            .unwrap();
        let browser = shared.spaces.running.lock().await;
        let mut changed = space.clone();
        changed.url = "https://changed.example.test/".into();
        for command in [
            Command::CloseSpace {
                space_id: id.clone(),
            },
            Command::DeleteSpace {
                space_id: id.clone(),
            },
            Command::SaveSpace {
                space: changed.clone(),
            },
        ] {
            let result =
                tokio::time::timeout(std::time::Duration::from_millis(250), app.handle(command))
                    .await
                    .unwrap();
            assert!(result.unwrap_err().contains("operation is running"));
            assert_eq!(profile(&shared.store, &id).unwrap().url, space.url);
        }
        drop(browser);
        release.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while shared.office_updates.get(&id).state
                == henia_protocol::SpaceRuntimeUpdateState::Checking
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        changed.url = space.url;
        changed.name = "Changed fixture label".into();
        let cleanup_id = crate::new_id();
        crate::office_update::remember_remote(
            &shared,
            &id,
            crate::office_update::RemoteJob {
                id: cleanup_id.clone(),
                page: crate::new_id(),
                project: Some("157".into()),
            },
        )
        .unwrap();
        for command in [
            Command::CloseSpace {
                space_id: id.clone(),
            },
            Command::DeleteSpace {
                space_id: id.clone(),
            },
            Command::SaveSpace {
                space: changed.clone(),
            },
        ] {
            assert!(app
                .handle(command)
                .await
                .unwrap_err()
                .contains("cleanup is required"));
            assert!(profile(&shared.store, &id).is_ok());
        }
        crate::office_update::forget_remote(&shared, &id, &cleanup_id).unwrap();
        app.handle(Command::SaveSpace { space: changed })
            .await
            .unwrap();
        app.handle(Command::CloseSpace {
            space_id: id.clone(),
        })
        .await
        .unwrap();
        app.handle(Command::DeleteSpace {
            space_id: id.clone(),
        })
        .await
        .unwrap();
        let before = shared.office_updates.get(&id).revision;
        assert!(crate::office_update::start(&shared, &id).is_err());
        assert_eq!(shared.office_updates.get(&id).revision, before);
        app.close().await;
    }

    #[tokio::test]
    async fn saving_an_unconnected_profile_does_not_wait_for_another_browser() {
        let data = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let shared = app.shared();
        let busy_browser = shared.spaces.running.lock().await;
        let id = crate::new_id();
        let result = tokio::time::timeout(
            std::time::Duration::from_millis(250),
            app.handle(Command::SaveSpace {
                space: Space {
                    id: id.clone(),
                    name: "Offline fixture".into(),
                    adapter: "browser_runtime".into(),
                    url: "https://example.com".into(),
                    projects: vec![],
                    engines: vec![],
                    connected: false,
                    error: None,
                    policy: Default::default(),
                    runtime_url: None,
                },
            }),
        )
        .await;
        let persisted = profiles(&shared.store).unwrap();
        drop(busy_browser);
        app.close().await;
        assert!(persisted.iter().any(|space| space.id == id));
        assert!(
            matches!(result, Ok(Ok(ResponseData::Space { .. }))),
            "an offline profile waited for a browser: {result:?}"
        );
    }

    #[tokio::test]
    async fn devtools_loss_invalidates_each_owned_channel_once() {
        let spaces = Spaces::default();
        let mut critical = spaces.subscribe_runtime();
        let (events, _) = broadcast::channel(2);
        let channels = Mutex::new(HashSet::from(["a".to_string(), "b".to_string()]));
        close_runtime_channels(&events, &spaces.runtime_events, &channels, "space");
        let mut closed = HashSet::new();
        for _ in 0..2 {
            let Event::SpaceCoreClosed {
                space_id,
                connection_id,
                code,
            } = critical.recv().await.unwrap()
            else {
                panic!("expected channel loss")
            };
            assert_eq!(space_id, "space");
            assert_eq!(code, 1012);
            closed.insert(connection_id);
        }
        assert_eq!(closed, HashSet::from(["a".to_string(), "b".to_string()]));
        assert!(crate::lock(&channels).is_empty());
        assert!(!accept_runtime_event(
            &channels,
            &Event::SpaceCoreMessage {
                space_id: "space".into(),
                connection_id: "a".into(),
                data: "late reply".into(),
            }
        ));

        close_runtime_channels(&events, &spaces.runtime_events, &channels, "space");
        assert!(matches!(
            critical.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn runtime_replies_survive_screencast_broadcast_overflow() {
        let spaces = Spaces::default();
        let mut critical = spaces.subscribe_runtime();
        let (events, mut ordinary) = broadcast::channel(2);
        publish_runtime(
            &events,
            &spaces.runtime_events,
            Event::SpaceCoreMessage {
                space_id: "space".into(),
                connection_id: "channel".into(),
                data: r#"{"kind":"response","id":7}"#.into(),
            },
        );
        for _ in 0..8192 {
            events
                .send((
                    String::new(),
                    Event::SpaceFrame {
                        space_id: "space".into(),
                        frame: "frame".into(),
                        width: 1,
                        height: 1,
                    },
                ))
                .unwrap();
        }
        assert!(matches!(
            ordinary.recv().await,
            Err(broadcast::error::RecvError::Lagged(_))
        ));
        assert!(
            matches!(critical.recv().await, Ok(Event::SpaceCoreMessage { data, .. }) if data.contains(r#""id":7"#))
        );
        assert!(matches!(
            critical.try_recv(),
            Err(broadcast::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn reattach_restores_bindings_on_the_same_target_without_navigation() {
        use futures_util::{SinkExt, StreamExt};
        use tokio_tungstenite::tungstenite::Message;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!(
            "ws://{}/devtools/page/original",
            listener.local_addr().unwrap()
        );
        let peer = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut first = tokio_tungstenite::accept_async(socket).await.unwrap();
            first.close(None).await.unwrap();
            let (socket, _) = listener.accept().await.unwrap();
            let mut restored = tokio_tungstenite::accept_async(socket).await.unwrap();
            let mut methods = Vec::new();
            while let Some(Ok(Message::Text(text))) = restored.next().await {
                let request: Value = serde_json::from_str(&text).unwrap();
                let method = request["method"].as_str().unwrap().to_owned();
                methods.push(method.clone());
                if method == "Runtime.evaluate" {
                    let expression = request["params"]["expression"].as_str().unwrap();
                    assert!(expression.contains("__heniaCoreSockets"));
                    assert!(expression.contains("sockets.delete(cid)"));
                    assert!(expression.contains("entry.ws.close()"));
                    assert!(!expression.contains("location"));
                }
                restored
                    .send(Message::Text(
                        json!({
                            "id":request["id"],"result":{"result":{"value":true}}
                        })
                        .to_string()
                        .into(),
                    ))
                    .await
                    .unwrap();
                if method == "Runtime.evaluate" {
                    break;
                }
            }
            assert_eq!(
                methods,
                [
                    "Page.enable",
                    "Runtime.enable",
                    "Runtime.addBinding",
                    "Runtime.addBinding",
                    "Page.startScreencast",
                    "Runtime.evaluate"
                ]
            );
        });
        let cdp = Cdp::connect(&url, |_, _, _| {}).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !cdp.closed.load(Ordering::Acquire) {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let restored = restore_cdp(&cdp).await.unwrap();
        drop(restored);
        peer.await.unwrap();
    }

    #[test]
    fn platform_row_ids_are_not_cli_conversation_ids() {
        let id = "6a16f5c7-a1ac-4198-9be0-ca03f85ab32a";
        assert_eq!(
            native_session_id(&format!("home/dev/.claude/projects/p/{id}.jsonl")).as_deref(),
            Some(id)
        );
        assert_eq!(
            native_session_id(&format!(
                "home/dev/.codex/sessions/2026/11/17/rollout-2026-11-17T00-00-00-{id}.jsonl"
            ))
            .as_deref(),
            Some(id)
        );
        for path in ["123", "file.jsonl", "../file", "123.jsonl", ""] {
            assert!(native_session_id(path).is_none());
        }
    }

    #[test]
    fn workspace_urls_reject_credentials_and_insecure_remote_access() {
        for url in [
            "file:///C:/private",
            "http://office.example",
            "https://user:secret@example.test",
            "https://example.test/?token=secret",
        ] {
            assert!(site_url(url).is_err(), "{url}");
        }
        assert_eq!(
            site_url(" https://work.example/#/work ").unwrap(),
            "https://work.example/"
        );
        assert!(site_url("http://127.0.0.1:5199").is_ok());
    }

    #[test]
    fn profile_ids_cannot_escape_the_profile_directory() {
        assert!(valid_id(&crate::new_id()));
        for id in [
            "",
            "../browser-profile",
            "/tmp",
            "x",
            "0000000000000000000000000000000/",
        ] {
            assert!(!valid_id(id));
        }
    }
}
