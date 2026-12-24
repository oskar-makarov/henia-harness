//! The external engine of a session: an agent spoken to over the Agent Client Protocol.
//!
//! The agent's updates become the same events Henia's own loop emits, its permission
//! requests go through `PermissionRequested`, and the file and terminal methods it calls
//! on Henia are checked against the session's permission mode and rules.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use henia_protocol::{
    AgentOption, AgentOptionValue, EngineKind, Event, FileAction, Message, ModelInfo, OutputStream,
    PermissionDecision, PermissionKind, PermissionMode, PermissionRequest, PlanItem, Role,
    SessionState, ToolCall, ToolCallKind, ToolResult, TurnEnd, Usage,
};
use serde_json::{json, Value};
use similar::TextDiff;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::evidence_side::{Ended, Watch};
use super::{blank_message, Session};
use crate::acp::{Connection, Incoming, RpcError};
use crate::acp_v2::{self, Adapter};
use crate::agents::SearchPath;
use crate::permissions::{default_prefix, rule_matches};
use crate::tools::{self, is_sensitive};
use crate::{lock, new_id};

/// How long a stopped turn may take to wind down before the agent is ended.
const CANCEL_GRACE: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(120);
const CHILD_IDLE_MS: u64 = 60_000;
const ROOT_IDLE_MS: u64 = 300_000;

#[path = "agent_recovery.rs"]
mod recovery;

#[cfg(test)]
#[path = "agent_idle_tests.rs"]
mod idle_tests;

/// What version 2 of the protocol needs beside version 1, once the agent chose it.
type V2 = Arc<OnceLock<Mutex<Adapter>>>;

/// A live agent process with its ACP session.
pub(super) struct AgentLink {
    pub(super) conn: Arc<Connection>,
    acp_session: String,
    /// Set when the agent speaks version 2 of the protocol.
    v2: V2,
    generation: AtomicU64,
    idle_cancel: Mutex<CancellationToken>,
    /// Options set through the older ACP methods, by option id.
    legacy: HashMap<String, &'static str>,
    terminals: Mutex<HashMap<String, Arc<Terminal>>>,
    /// The cost of the whole conversation the agent last reported, in USD.
    cost_usd: Mutex<Option<f64>>,
    /// The conversation is older than this process: its cost may go on from before.
    resumed: bool,
    /// The isolation of commands it was started with.
    sandbox: Option<henia_protocol::SandboxSettings>,
    /// Actions the user allowed in this turn that the agent may carry out through Henia's
    /// file and terminal methods without a second question, each exactly once.
    grants: Mutex<Vec<Grant>>,
}

/// An action the user allowed through the agent's own permission request.
struct Grant {
    /// The agent's tool call the user allowed. The grant ends with it.
    call_id: String,
    kind: PermissionKind,
    path: Option<PathBuf>,
    command: Option<String>,
    /// Where the command was said to run: the project folder unless the call named one.
    cwd: PathBuf,
}

/// What the agent reported during the current turn.
#[derive(Default)]
pub(super) struct AgentTurn {
    /// True only between sending session/prompt and closing its drained response.
    active: bool,
    /// When the update that is being looked at came from the agent.
    arrived: Option<u64>,
    /// The agent's id of the message being streamed.
    agent_message: Option<String>,
    tools: HashMap<String, ToolState>,
    /// Terminal id to the tool call that shows it.
    terminal_calls: HashMap<String, String>,
    /// Updates replayed by `session/load` are not shown again.
    replaying: bool,
    /// First import is staged until session/load succeeds, then persisted once.
    importing: Option<Vec<Value>>,
}

struct ToolState {
    title: String,
    kind: Option<ToolCallKind>,
    raw_input: Value,
    content: Vec<Value>,
    raw_output: Value,
    /// What a command of the agent itself printed, and its exit code once the agent named one.
    ran: Option<(String, Option<i32>)>,
    finished: bool,
    /// A call of Henia's own tool through the bridge: the Henia tool it runs. Its card
    /// is Henia's own and shows once Henia runs it (`shown`), with Henia's result.
    bridge: Option<&'static str>,
    shown: bool,
    /// The check the agent runs itself, once its command is known.
    watch: Option<Watch>,
    /// How the call stands in the feed and in the history.
    told: Option<Told>,
}

/// What the clients were last told about a call.
struct Told {
    message_id: String,
    name: String,
    title: String,
    kind: Option<ToolCallKind>,
    arguments: String,
}

struct Terminal {
    output: Mutex<(String, bool)>,
    limit: usize,
    exit: Mutex<Option<Option<i32>>>,
    exited: CancellationToken,
    kill: CancellationToken,
    /// The app the command serves, if it starts one.
    app: Option<Arc<crate::apps::Watch>>,
}

fn rpc(code: i64, message: impl Into<String>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
        data: Value::Null,
    }
}

impl Session {
    pub fn is_agent(&self) -> bool {
        lock(&self.data).info.engine.kind == EngineKind::Agent
    }

    /// Starts the agent in the background so its options are known before the first
    /// message. A failure is shown on the session.
    /// `model` is set as part of connecting, so no turn ever runs before it is in place.
    pub fn start_agent(self: &Arc<Self>, model: Option<String>) {
        lock(&self.data).agent_model = model;
        lock(&self.data).agent_start_cancel = CancellationToken::new();
        let session = self.clone();
        tokio::spawn(async move {
            if let Err(error) = session.connect_agent().await {
                if lock(&session.data).agent_start_cancel.is_cancelled() {
                    return;
                }
                session.update_info(|info| info.last_error = Some(error.clone()));
                session.emit(Event::Error { message: error });
            }
        });
    }

    /// Starts the agent and its ACP session, or returns the running one.
    pub(super) async fn connect_agent(self: &Arc<Self>) -> Result<Arc<AgentLink>, String> {
        let _guard = self.connecting.lock().await;
        let existing = lock(&self.data).agent.clone();
        if let Some(link) = existing {
            // Its commands follow the isolation it was started with: changed settings need
            // a new start.
            if !link.conn.closed.is_cancelled() && link.sandbox == self.sandbox().fingerprint() {
                link.generation.fetch_add(1, Ordering::Relaxed);
                lock(&link.idle_cancel).cancel();
                self.arm_agent_idle_cleanup();
                return Ok(link);
            }
            self.drop_agent(&link).await;
        }
        let (agent_id, project) = {
            let data = lock(&self.data);
            let id = data
                .info
                .engine
                .agent_id
                .clone()
                .ok_or("This session has no agent.")?;
            (id, PathBuf::from(&data.info.project_path))
        };
        let mut launch = self
            .shared
            .agents
            .launch(&agent_id, &self.shared.custom_agents()?)?;
        if agent_id == "codex-acp" {
            let configured = launch
                .env
                .iter()
                .find(|(key, _)| key == "CODEX_CONFIG")
                .map(|(_, value)| value.clone())
                .or_else(|| std::env::var("CODEX_CONFIG").ok());
            let config = crate::delegate::codex_config(configured.as_deref())?;
            launch.env.retain(|(key, _)| key != "CODEX_CONFIG");
            launch.env.push(("CODEX_CONFIG".into(), config));
        }
        launch.env.extend(crate::process::session_env(&self.id));
        let sandbox = self.sandbox();
        let launch = sandbox.launch(&agent_id, launch).await?;
        let admission_cancel = {
            let data = lock(&self.data);
            data.cancel
                .clone()
                .unwrap_or_else(|| data.agent_start_cancel.clone())
        };
        let resource_lease = self
            .shared
            .pool
            .acquire_resource(&self.id, crate::resource::Kind::Cli, &admission_cancel)
            .await?;
        if admission_cancel.is_cancelled() {
            return Err(super::STOPPED.into());
        }
        let (conn, incoming) = resource_lease
            .start(|| Connection::spawn(&launch, &project, henia_protocol::ProcessKind::Agent))?;
        if let Some(pid) = conn.pid() {
            resource_lease.set_pid(pid);
        }
        conn.resource_lease(resource_lease);
        let v2: V2 = Arc::default();
        tokio::spawn(
            self.clone()
                .serve(conn.clone(), incoming, agent_id.clone(), v2.clone()),
        );

        let setup = async {
            let mut capabilities = json!({
                "fs": { "readTextFile": true, "writeTextFile": true },
                "terminal": true
            });
            // Claude Code's adapter names the exit code of a command only to a client that
            // asks for its output this way. Codex's names it in any case.
            if agent_id == "claude-acp" {
                capabilities["_meta"] = json!({ "terminal_output": true });
            }
            let (version, init) = acp_v2::initialize(&conn, &capabilities, acp_v2::newest_first())
                .await
                .map_err(|e| {
                    format!("{} did not start the protocol: {}", launch.name, e.message)
                })?;
            if !acp_v2::supported(version) {
                return Err(format!(
                    "{} speaks ACP version {}, Henia speaks versions {:?}.",
                    launch.name,
                    init["protocolVersion"],
                    acp_v2::VERSIONS
                ));
            }
            let second = version == 2;
            let offers = &init["capabilities"]["session"];
            if second {
                if offers.is_null() {
                    return Err(format!("{} does not offer sessions.", launch.name));
                }
                let _ = v2.set(Mutex::default());
            }
            let takes_http = if second {
                !offers["mcp"]["http"].is_null()
            } else {
                init["agentCapabilities"]["mcpCapabilities"]["http"].as_bool() == Some(true)
            };
            // Proxy memory through Henia so a long CLI session can renew its sign-in.
            let memory = if crate::memory::connected(&self.shared) {
                Some(
                    crate::bridge::Bridge::memory_server_for(&self.shared, &self.id, takes_http)
                        .await?,
                )
            } else {
                None
            };
            let mut mcp_servers: Vec<Value> = memory.iter().cloned().collect();
            // Henia's own tools, for every agent: over HTTP where it takes that, else
            // through the stdio relay every ACP agent takes.
            let bridged =
                match crate::bridge::Bridge::server_for(&self.shared, &self.id, takes_http).await {
                    Ok(server) => {
                        mcp_servers.push(server);
                        true
                    }
                    Err(error) => {
                        self.emit(Event::Error {
                            message: format!(
                                "Henia's tools are not available to the agent: {error}"
                            ),
                        });
                        false
                    }
                };
            let (memory, bridged) = if second {
                // An agent may take neither local nor remote servers.
                let offered = mcp_servers.len();
                mcp_servers = acp_v2::mcp_servers(&mcp_servers, offers);
                let all = mcp_servers.len() == offered;
                (memory.filter(|_| all), bridged && all)
            } else {
                (memory, bridged)
            };
            let memory = memory.map(|_| henia_protocol::AgentMemory::ToolsOnly);
            let stored_key = format!("acp_session:{}", self.id);
            let stored: Option<String> = self.shared.store.setting(&stored_key)?;
            let fork_key = format!("agent_fork:{}", self.id);
            let source: Option<String> = self.shared.store.setting(&fork_key)?;
            let can_load =
                second || init["agentCapabilities"]["loadSession"].as_bool() == Some(true);
            // Version 2 resumes a conversation and shows its history again only when asked.
            let load = |id: &str, history: bool| {
                if let Some(v2) = v2.get() {
                    lock(v2).set_session(id);
                }
                let mut params = json!({ "sessionId": id, "cwd": project.display().to_string(), "mcpServers": mcp_servers });
                if second && history {
                    params["replayFrom"] = json!({ "type": "start" });
                }
                let method = if second {
                    "session/resume"
                } else {
                    "session/load"
                };
                (method, params)
            };
            let cwd = project.display().to_string();
            // Extra folders go to the agents that take them. ACP has no field for them;
            // Claude Code's adapter passes `_meta.claudeCode.options` on to its SDK.
            let extra = lock(&self.data).info.extra_roots.clone();
            let with_dirs = |mut params: Value| {
                if agent_id.contains("claude") {
                    params["_meta"] = json!({ "claudeCode": { "options": {
                        "disallowedTools": ["Agent", "Task"]
                    } } });
                    if !extra.is_empty() {
                        params["_meta"]["claudeCode"]["options"]["additionalDirectories"] =
                            json!(extra);
                    }
                    sandbox.claude_options(&launch, &mut params["_meta"]["claudeCode"]["options"]);
                }
                params
            };
            let mut created = None;
            if stored.is_some()
                && !can_load
                && self
                    .shared
                    .store
                    .setting(&format!("agent_external:{}", self.id))?
                    .is_some()
            {
                return Err(format!(
                    "{} cannot restore the imported conversation.",
                    launch.name
                ));
            }
            if let Some(source) = &source {
                if !can_load || (second && offers["fork"].is_null()) {
                    return Err(format!(
                        "{} cannot load a forked conversation.",
                        launch.name
                    ));
                }
                let forked = if let Some(stored) = &stored {
                    stored.clone()
                } else {
                    let result = conn
                        .request(
                            "session/fork",
                            with_dirs(
                                json!({"sessionId":source,"cwd":cwd,"mcpServers":mcp_servers}),
                            ),
                        )
                        .await
                        .map_err(|e| {
                            format!(
                                "{} could not fork the conversation: {}",
                                launch.name, e.message
                            )
                        })?;
                    let id = result["sessionId"]
                        .as_str()
                        .filter(|id| !id.is_empty() && *id != source)
                        .ok_or("The agent did not return an independent conversation ID.")?
                        .to_string();
                    self.shared.store.set_setting(&stored_key, Some(&id))?;
                    id
                };
                lock(&self.data).agent_turn.importing = Some(Vec::new());
                let (method, params) = load(&forked, true);
                let loaded = conn.request(method, with_dirs(params)).await;
                let updates = lock(&self.data)
                    .agent_turn
                    .importing
                    .take()
                    .unwrap_or_default();
                let result = loaded.map_err(|e| {
                    format!(
                        "{} could not load the forked conversation: {}",
                        launch.name, e.message
                    )
                })?;
                self.importing_history
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                let imported = (|| -> Result<(), String> {
                    for update in updates {
                        if update["sessionUpdate"] == "user_message_chunk" {
                            self.finish_agent_message()?;
                            if let Some(text) =
                                update["content"]["text"].as_str().filter(|t| !t.is_empty())
                            {
                                let message = Message {
                                    role: Role::User,
                                    text: text.to_string(),
                                    ..blank_message(new_id())
                                };
                                self.append(message.clone())?;
                                self.emit(Event::InputDelivered {
                                    queue_id: None,
                                    message,
                                });
                            }
                        } else {
                            self.on_update(&update)?;
                        }
                    }
                    self.finish_agent_message()
                })();
                self.importing_history
                    .store(false, std::sync::atomic::Ordering::Relaxed);
                imported?;
                self.shared.store.set_setting(&fork_key, None)?;
                // An imported session must never silently lose its fork on a later reconnect.
                self.shared
                    .store
                    .set_setting(&format!("agent_external:{}", self.id), Some("true"))?;
                self.emit(Event::HistoryChanged);
                self.update_info(|_| {});
                created = Some((forked, result));
            } else if let (Some(acp_session), true) = (&stored, can_load) {
                lock(&self.data).agent_turn.replaying = true;
                let (method, params) = load(acp_session, false);
                let loaded = conn.request(method, with_dirs(params)).await;
                lock(&self.data).agent_turn.replaying = false;
                if let Ok(result) = loaded {
                    created = Some((acp_session.clone(), result));
                } else if self
                    .shared
                    .store
                    .setting(&format!("agent_external:{}", self.id))?
                    .is_some()
                {
                    return Err(format!(
                        "{} could not restore the imported conversation.",
                        launch.name
                    ));
                }
            }
            let resumed = created.is_some();
            let (acp_session, mut result) = match created {
                Some(created) => created,
                None => {
                    let result = conn
                        .request(
                            "session/new",
                            with_dirs(json!({ "cwd": cwd, "mcpServers": mcp_servers })),
                        )
                        .await
                        .map_err(|e| self.setup_error(&agent_id, &launch.name, e))?;
                    let id = result["sessionId"]
                        .as_str()
                        .ok_or_else(|| format!("{} returned no session id.", launch.name))?
                        .to_string();
                    (id, result)
                }
            };
            if let Some(v2) = v2.get() {
                lock(v2).set_session(&acp_session);
                self.on_update(&acp_v2::commands(&result))?;
                result = acp_v2::config_options(&result);
            }
            // A conversation nothing was sent to yet is not kept by the agent, and nothing is
            // lost with it: Henia's history still goes with the first message.
            let unused_key = format!("acp_unused:{}", self.id);
            let unused = self.shared.store.setting(&unused_key)?;
            if stored.is_some() && !resumed && stored != unused {
                self.emit(Event::ConversationReset {
                    id: new_id(),
                    agent_name: launch.name.clone(),
                });
            }
            self.shared
                .store
                .set_setting(&stored_key, Some(&acp_session))?;
            if !resumed {
                self.shared
                    .store
                    .set_setting(&recovery::key(&self.id), Some(&acp_session))?;
                self.shared
                    .store
                    .set_setting(&unused_key, Some(&acp_session))?;
                self.fresh_agent_conversation();
            }
            Ok((acp_session, result, memory, bridged, resumed))
        };
        let setup = tokio::select! {
            done = tokio::time::timeout(CONNECT_TIMEOUT, setup) => done,
            _ = admission_cancel.cancelled() => {
                conn.shutdown().await;
                return Err(super::STOPPED.into());
            }
        };
        let (acp_session, result, memory, bridged, resumed) = match setup {
            Ok(Ok(done)) => done,
            Ok(Err(error)) => {
                conn.shutdown().await;
                return Err(error);
            }
            Err(_) => {
                conn.shutdown().await;
                return Err(format!(
                    "{} did not answer within two minutes.",
                    launch.name
                ));
            }
        };
        if agent_id.contains("codex") {
            self.shared.store.set_setting(
                &format!("codex_conversation:{agent_id}"),
                Some(&acp_session),
            )?;
        }
        let mut legacy = HashMap::new();
        let options = parse_options(&result, &mut legacy);
        let link = Arc::new(AgentLink {
            conn,
            acp_session,
            v2,
            generation: AtomicU64::new(1),
            idle_cancel: Mutex::new(CancellationToken::new()),
            legacy,
            terminals: Mutex::default(),
            grants: Mutex::default(),
            cost_usd: Mutex::default(),
            resumed,
            sandbox: sandbox.fingerprint(),
        });
        lock(&self.data).agent = Some(link.clone());
        self.set_options(options, &launch.name);
        self.update_info(|info| {
            info.engine.memory = memory;
            info.engine.henia_tools = bridged.then_some(true);
        });
        // The model asked for at creation, before anyone else can use the link.
        let model = lock(&self.data).agent_model.take();
        if let Some(model) = model {
            if let Err(error) = self.apply_agent_option(&link, None, &model).await {
                self.drop_agent(&link).await;
                return Err(error);
            }
        }
        link.conn.resources_settled();
        self.arm_agent_idle_cleanup();
        Ok(link)
    }

    fn setup_error(&self, agent_id: &str, name: &str, error: RpcError) -> String {
        if unavailable_error(error.code, &error.message) {
            self.mark_unavailable();
        }
        if crate::agents::is_sign_in_error(Some(error.code), &error.message) {
            let hint = crate::agents::login_hint(agent_id)
                .unwrap_or("Sign in with the agent's own CLI in a terminal.");
            return format!("{name} needs you to sign in ({}). {hint}", error.message);
        }
        format!("{name} reported an error: {}", error.message)
    }

    fn set_options(&self, options: Vec<AgentOption>, name: &str) {
        let model = options
            .iter()
            .find(|o| o.category.as_deref() == Some("model"))
            .map(|o| o.current.clone());
        self.update_info(|info| {
            info.engine.agent_name = Some(name.to_string());
            info.engine.agent_picks_model = model.is_none();
            info.engine.options = options;
            info.model = model;
        });
        self.shared.share_agent_models(&self.info());
    }

    /// Models the agent offers, in the shape of a provider's model list.
    pub async fn agent_models(self: &Arc<Self>) -> Result<Vec<ModelInfo>, String> {
        self.connect_agent().await?;
        let data = lock(&self.data);
        let option = data
            .info
            .engine
            .options
            .iter()
            .find(|o| o.category.as_deref() == Some("model"));
        Ok(option
            .map(|o| {
                o.values
                    .iter()
                    .map(|v| ModelInfo {
                        id: v.value.clone(),
                        name: Some(v.name.clone()),
                        ..Default::default()
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Sets one of the agent's options. A model is set through the option of category `model`.
    pub async fn set_agent_option(
        self: &Arc<Self>,
        option_id: Option<&str>,
        value: &str,
    ) -> Result<(), String> {
        let link = self.connect_agent().await?;
        self.apply_agent_option(&link, option_id, value).await
    }

    /// Puts the agent's own mode next to Henia's permission mode, when the agent is up and
    /// offers a mode that matches. Nothing changes when it offers none.
    pub async fn sync_agent_mode(self: &Arc<Self>, mode: PermissionMode) -> Result<(), String> {
        let link = lock(&self.data).agent.clone();
        match link {
            Some(link) => self.follow_mode(&link, mode).await,
            None => Ok(()),
        }
    }

    async fn follow_mode(&self, link: &AgentLink, mode: PermissionMode) -> Result<(), String> {
        let pick = {
            let data = lock(&self.data);
            data.info
                .engine
                .options
                .iter()
                .find(|o| o.category.as_deref() == Some("mode"))
                .and_then(|o| agent_mode(o, mode).map(|v| (o.id.clone(), v, o.current.clone())))
        };
        match pick {
            Some((id, value, current)) if value != current => {
                self.apply_agent_option(link, Some(&id), &value).await
            }
            _ => Ok(()),
        }
    }

    /// Sets an option on a link that is already up.
    async fn apply_agent_option(
        &self,
        link: &AgentLink,
        option_id: Option<&str>,
        value: &str,
    ) -> Result<(), String> {
        let (option, name) = {
            let data = lock(&self.data);
            let option = data
                .info
                .engine
                .options
                .iter()
                .find(|o| match option_id {
                    Some(id) => o.id == id,
                    None => o.category.as_deref() == Some("model"),
                })
                .cloned()
                .ok_or("The agent does not offer this option. It picks the model itself.")?;
            (
                option,
                data.info.engine.agent_name.clone().unwrap_or_default(),
            )
        };
        if !option.values.iter().any(|v| v.value == value) {
            return Err(format!(
                "`{value}` is not one of the values the agent offers."
            ));
        }
        let session = link.acp_session.clone();
        match link.legacy.get(&option.id) {
            Some(method) => {
                let key = if *method == "session/set_mode" {
                    "modeId"
                } else {
                    "modelId"
                };
                link.conn
                    .request(method, json!({ "sessionId": session, key: value }))
                    .await
                    .map_err(|e| e.message)?;
                let mut options = lock(&self.data).info.engine.options.clone();
                if let Some(o) = options.iter_mut().find(|o| o.id == option.id) {
                    o.current = value.to_string();
                }
                self.set_options(options, &name);
            }
            None => {
                let mut params =
                    json!({ "sessionId": session, "configId": option.id, "value": value });
                if link.v2.get().is_some() {
                    params["type"] = json!("id");
                }
                let result = link
                    .conn
                    .request("session/set_config_option", params)
                    .await
                    .map_err(|e| e.message)?;
                let result = acp_v2::config_options(&result);
                let mut legacy = HashMap::new();
                self.set_options(parse_options(&result, &mut legacy), &name);
            }
        }
        if !self.is_busy() {
            self.finish_agent_message()?;
            self.update_info(|_| {});
        }
        Ok(())
    }

    /// One turn on the agent: the pending user text goes out as one prompt, repeated while
    /// input queued during the turn is waiting.
    pub(super) async fn agent_turn(
        self: &Arc<Self>,
        cancel: &CancellationToken,
    ) -> Result<TurnEnd, String> {
        let mut hook_rounds = 0;
        loop {
            self.deliver_queue()?;
            // An agent that does not start is unavailable: a task's chain goes on elsewhere.
            let link = match self.connect_agent().await {
                Ok(link) => link,
                Err(_) if cancel.is_cancelled() => return Ok(TurnEnd::Stopped),
                Err(error) => {
                    self.mark_unavailable();
                    return Err(error);
                }
            };
            let work = match self
                .shared
                .pool
                .acquire_resource(&self.id, crate::resource::Kind::Work, cancel)
                .await
            {
                Ok(work) => work,
                Err(_) if cancel.is_cancelled() => return Ok(TurnEnd::Stopped),
                Err(error) => return Err(error),
            };
            let pending = lock(&self.data).agent_prompt.clone();
            let text = recovery::prompt(self, &link.acp_session, &pending)?;
            self.shared
                .store
                .set_setting(&format!("acp_unused:{}", self.id), None)?;
            let text = self.brief_agent(&link.acp_session, text);
            lock(&self.data).agent_prompt.clear();
            lock(&self.data).agent_turn = AgentTurn {
                active: true,
                ..AgentTurn::default()
            };
            lock(&link.grants).clear();
            if let Some(pid) = link.conn.pid() {
                crate::process::working(pid);
            }
            let session = link.acp_session.clone();
            let params =
                json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] });
            let prompt = async {
                match link.v2.get() {
                    Some(v2) => acp_v2::prompt(&link.conn, v2, params).await,
                    None => link.conn.request("session/prompt", params).await,
                }
            };
            tokio::pin!(prompt);
            // ACP has no way to add input to a running turn: a message sent now cancels the
            // turn (the agent keeps its context) and goes out as the next prompt.
            let mut interrupted = false;
            let result = tokio::select! {
                result = &mut prompt => Some(result),
                _ = cancel.cancelled() => None,
                _ = self.urgent_requested() => {
                    interrupted = true;
                    None
                }
            };
            let result = match result {
                Some(result) => result,
                None => {
                    link.conn
                        .notify("session/cancel", json!({ "sessionId": session }));
                    if interrupted {
                        // The turn token stays, so a question still on screen is answered
                        // as cancelled, as ACP expects after `session/cancel`; otherwise the
                        // next turn's questions would wait behind it.
                        lock(&self.data).pending = None;
                    }
                    match tokio::time::timeout(CANCEL_GRACE, &mut prompt).await {
                        Ok(result) => result,
                        Err(_) => {
                            self.drop_agent(&link).await;
                            Ok(json!({ "stopReason": "cancelled" }))
                        }
                    }
                }
            };
            // The adapter may answer while a Henia tool is still unwinding. Its
            // result and wait must settle before TurnFinished can be published.
            let tools = self.bridge_lock.lock().await;
            let stopped = cancel.is_cancelled();
            drop(work);
            self.close_agent_turn(if stopped {
                "Stopped by the user."
            } else if interrupted {
                "Cancelled: the user sent a new message."
            } else {
                "The agent ended the turn before this call finished."
            })?;
            drop(tools);
            if let Ok(result) = &result {
                recovery::consume(self, &link.acp_session)?;
                // Read first: `record_agent_turn` locks `data`, and `cost_usd` is never
                // held while `data` is locked.
                let total = *lock(&link.cost_usd);
                self.record_agent_turn(&result["usage"], &link.acp_session, link.resumed, total);
            }
            let result = match result {
                Ok(result) => result,
                Err(error) => {
                    // The brief is not sent again: the conversation got it with this prompt,
                    // and a new conversation is briefed when it starts.
                    if link.conn.closed.is_cancelled() {
                        let message = link.conn.exit_message();
                        self.drop_agent(&link).await;
                        // The prompt goes to the next engine of a task's chain, if any.
                        lock(&self.data).agent_prompt.splice(0..0, pending.clone());
                        self.mark_unavailable();
                        self.record_error(
                            crate::telemetry::Area::Agent,
                            crate::telemetry::Code::of("agent_exited"),
                        );
                        return Err(message);
                    }
                    let agent_id = lock(&self.data)
                        .info
                        .engine
                        .agent_id
                        .clone()
                        .unwrap_or_default();
                    let name = lock(&self.data)
                        .info
                        .engine
                        .agent_name
                        .clone()
                        .unwrap_or_default();
                    // ACP has no field for limits: an agent says so in its error text, without
                    // a reset time, so the turn is tried again after growing pauses.
                    let lower = error.message.to_lowercase();
                    let limit_words = [
                        "rate limit",
                        "usage limit",
                        "limit reached",
                        "quota",
                        "too many requests",
                    ];
                    if limit_words.iter().any(|w| lower.contains(w)) {
                        // The prompt goes out again when the turn continues.
                        lock(&self.data).agent_prompt.splice(0..0, pending.clone());
                        // A reset the agent reported before (its usage updates or session
                        // files) makes this a wait for that time, shared with other sessions.
                        let reset = crate::meters::agent_reset(
                            &self.shared.store,
                            &agent_id,
                            self.shared.clock.now_ms(),
                        );
                        let kind = match reset {
                            Some(_) => henia_protocol::LimitWaitKind::Reset,
                            None => henia_protocol::LimitWaitKind::Backoff,
                        };
                        return Err(self.limited(
                            kind,
                            format!("agent:{agent_id}"),
                            reset,
                            error.message.clone(),
                        ));
                    }
                    let auth = error.code == -32000;
                    self.record_error(
                        crate::telemetry::Area::Agent,
                        crate::telemetry::Code::of(if auth {
                            "auth_required"
                        } else {
                            "agent_error"
                        }),
                    );
                    if unavailable_error(error.code, &error.message) {
                        lock(&self.data).agent_prompt.splice(0..0, pending.clone());
                        self.mark_unavailable();
                    }
                    // A new sign-in is read only when the agent starts again.
                    if crate::agents::is_sign_in_error(Some(error.code), &error.message) {
                        self.drop_agent(&link).await;
                    }
                    return Err(self.setup_error(&agent_id, &name, error));
                }
            };
            match result["stopReason"].as_str() {
                _ if stopped => return Ok(TurnEnd::Stopped),
                _ if interrupted => continue,
                Some("cancelled") => return Ok(TurnEnd::Stopped),
                Some("max_tokens") => return Err("The agent hit its token limit.".into()),
                Some("max_turn_requests") => {
                    return Err("The agent hit its limit of model requests for one turn.".into())
                }
                Some("refusal") => return Err("The agent refused to continue.".into()),
                _ => {}
            }
            if lock(&self.data).queue.is_empty() {
                if let Some(feedback) = self.turn_end_hooks(&mut hook_rounds, cancel).await {
                    self.evidence_feedback(&feedback);
                    self.add_user_message(None, feedback)?;
                    continue;
                }
                if cancel.is_cancelled() {
                    return Ok(TurnEnd::Stopped);
                }
                return Ok(TurnEnd::Finished);
            }
        }
    }

    /// Counts one agent turn. Tokens come from the prompt answer when the agent includes
    /// them, else from Codex's own session file; the cost from the change in the conversation
    /// cost it reports since the last record. Neither is required by ACP, so both may be missing: they are then unknown,
    /// not zero.
    fn record_agent_turn(
        &self,
        usage: &Value,
        acp_session: &str,
        resumed: bool,
        total: Option<f64>,
    ) {
        let info = self.info();
        let agent_id = info.engine.agent_id.clone().unwrap_or_default();
        let find = |names: &[&str]| names.iter().find_map(|n| usage[*n].as_u64());
        let input = find(&["inputTokens", "input_tokens"]);
        let output = find(&["outputTokens", "output_tokens"]);
        // (input, output, reasoning, cached), as far as anything reported them.
        // Thinking and cached tokens are parts of the output and the input.
        let written = find(&["cachedWriteTokens"]).unwrap_or(0);
        let mut counted = (input.is_some() || output.is_some()).then(|| {
            let cached = find(&["cachedReadTokens", "cachedTokens"]).unwrap_or(0);
            (
                crate::usage::whole_input(
                    input.unwrap_or(0),
                    output.unwrap_or(0),
                    cached,
                    written,
                    find(&["totalTokens"]),
                ),
                output.unwrap_or(0),
                find(&["thoughtTokens", "reasoningTokens"]).unwrap_or(0),
                cached,
            )
        });
        if counted.is_none() && agent_id.contains("codex") {
            let since = lock(&self.data).stats.started;
            let totals = crate::meters::codex_home()
                .and_then(|root| crate::meters::codex_rollout(&root, acp_session))
                .and_then(|file| crate::meters::codex_totals(&file, since));
            // A turn sends several prompts when it is interrupted or a hook answers: each
            // counts from the total read after the one before, never twice.
            let turn = totals.and_then(|(before, last)| {
                let mut data = lock(&self.data);
                let base = match data.codex_seen {
                    Some((started, seen)) if started == since => seen,
                    _ => before,
                };
                data.codex_seen = Some((since, last));
                Some(last.since(&base)).filter(|t| !t.is_empty())
            });
            if let Some(turn) = turn {
                counted = Some((turn.input, turn.output, turn.reasoning, turn.cached));
                if let Some(window) = turn.window {
                    let window = u32::try_from(window).unwrap_or(u32::MAX);
                    self.update_info(|info| info.context_limit = Some(window));
                }
            }
        }
        let small = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        let (input, output, reasoning, cached) = counted.unwrap_or_default();
        let engine = format!("agent:{agent_id}");
        let cost_usd = total.and_then(|total| {
            let records = self.shared.store.usage().unwrap_or_default();
            crate::usage::added_cost(&records, &self.id, &engine, acp_session, resumed, total)
        });
        {
            let mut data = lock(&self.data);
            data.turn_costs.push(cost_usd);
            data.stats.tokens_in += input;
            data.stats.tokens_out += output;
            if counted.is_some() {
                let sum = data.agent_usage.get_or_insert_with(Usage::default);
                sum.prompt_tokens = sum.prompt_tokens.saturating_add(small(input));
                sum.completion_tokens = sum.completion_tokens.saturating_add(small(output));
                sum.reasoning_tokens = sum.reasoning_tokens.saturating_add(small(reasoning));
            }
        }
        // Read apart: two locks of `data` in one statement would wait for each other.
        let (schedule_id, purpose) = {
            let data = lock(&self.data);
            (
                data.schedule_id.clone(),
                data.service_purpose.map(str::to_string),
            )
        };
        self.shared.record_usage(henia_protocol::UsageRecord {
            at: crate::now_ms(),
            session_id: self.id.clone(),
            engine,
            model: info.model.clone(),
            input_tokens: small(input),
            output_tokens: small(output),
            reasoning_tokens: small(reasoning),
            cached_tokens: small(cached),
            cost_usd,
            cost_source: if cost_usd.is_some() {
                henia_protocol::CostSource::Agent
            } else {
                henia_protocol::CostSource::Unknown
            },
            schedule_id,
            purpose,
            cache_write_tokens: small(written),
            conversation: Some(acp_session.to_string()),
            conversation_usd: total,
            ..Default::default()
        });
    }

    pub(super) async fn drop_agent(&self, link: &Arc<AgentLink>) {
        lock(&link.idle_cancel).cancel();
        {
            let mut data = lock(&self.data);
            if data.agent.as_ref().is_some_and(|l| Arc::ptr_eq(l, link)) {
                data.agent = None;
            }
        }
        link.conn.shutdown().await;
    }

    fn agent_can_idle(data: &super::Data, link: &Arc<AgentLink>, generation: u64) -> bool {
        data.agent
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, link))
            && link.generation.load(Ordering::Relaxed) == generation
            && data.cancel.is_none()
            && data.pending.is_none()
            && data.queue.is_empty()
            && matches!(
                data.info.state,
                SessionState::Idle | SessionState::Done | SessionState::Error
            )
            && !link.conn.has_pending_requests()
            && !link.v2.get().is_some_and(|v2| lock(v2).busy())
            && lock(&link.terminals)
                .values()
                .all(|terminal| terminal.exited.is_cancelled())
    }

    /// One cancellable timer per link. Completed children get a short grace period;
    /// foreground conversations may reuse their CLI for longer between messages.
    pub(super) fn arm_agent_idle_cleanup(self: &Arc<Self>) {
        let (link, delay) = {
            let data = lock(&self.data);
            let Some(link) = data.agent.clone() else {
                return;
            };
            if data.cancel.is_some() {
                return;
            }
            let delay = if data.info.parent_id.is_some() {
                CHILD_IDLE_MS
            } else {
                ROOT_IDLE_MS
            };
            (link, delay)
        };
        let cancel = CancellationToken::new();
        let generation = {
            let mut idle = lock(&link.idle_cancel);
            idle.cancel();
            *idle = cancel.clone();
            link.generation.load(Ordering::Relaxed)
        };
        let session = Arc::downgrade(self);
        let clock = self.shared.clock.clone();
        let deadline = clock.now_ms().saturating_add(delay);
        tokio::spawn(async move {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = clock.sleep_until(deadline) => {}
            }
            if let Some(session) = session.upgrade() {
                if !session.cleanup_idle_agent(&link, generation).await
                    && !cancel.is_cancelled()
                    && lock(&session.data)
                        .agent
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, &link))
                    && link.generation.load(Ordering::Relaxed) == generation
                {
                    session.arm_agent_idle_cleanup();
                }
            }
        });
    }

    async fn cleanup_idle_agent(&self, link: &Arc<AgentLink>, generation: u64) -> bool {
        let _connect = self.connecting.lock().await;
        self.cleanup_idle_agent_locked(link, generation).await
    }

    pub(crate) fn agent_connected(&self) -> bool {
        lock(&self.data).agent.is_some()
    }

    pub(crate) async fn reclaim_idle_agent(&self) {
        let candidate = lock(&self.data).agent.clone();
        let Some(link) = candidate else { return };
        let generation = link.generation.load(Ordering::Relaxed);
        if !Self::agent_can_idle(&lock(&self.data), &link, generation) {
            return;
        }
        let Ok(_connect) = self.connecting.try_lock() else {
            return;
        };
        self.cleanup_idle_agent_locked(&link, generation).await;
    }

    async fn cleanup_idle_agent_locked(&self, link: &Arc<AgentLink>, generation: u64) -> bool {
        if !Self::agent_can_idle(&lock(&self.data), link, generation) {
            return false;
        }
        if link.conn.has_live_server().await {
            return false;
        }
        // A message can arrive while the OS scan awaits. Detach under the same data lock
        // send_input uses to set busy. A new turn then reconnects after this shutdown.
        {
            let mut data = lock(&self.data);
            if !Self::agent_can_idle(&data, link, generation) {
                return false;
            }
            data.agent = None;
        }
        self.drop_agent(link).await;
        true
    }

    /// Ends the streamed message and gives every unfinished tool call a result.
    fn close_agent_turn(&self, reason: &str) -> Result<(), String> {
        lock(&self.data).agent_turn.active = false;
        // Approvals the agent did not use do not outlive the turn, a stop or a crash.
        if let Some(link) = lock(&self.data).agent.clone() {
            lock(&link.grants).clear();
        }
        self.finish_agent_message()?;
        let open: Vec<String> = {
            let data = lock(&self.data);
            data.agent_turn
                .tools
                .iter()
                .filter(|(_, t)| !t.finished)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for call_id in open {
            self.finish_tool(&call_id, Some(reason))?;
        }
        Ok(())
    }

    pub(super) fn finish_agent_message(&self) -> Result<(), String> {
        let message = {
            let mut data = lock(&self.data);
            data.agent_turn.agent_message = None;
            data.streaming.take()
        };
        match message {
            Some(message) if !message.text.is_empty() || !message.reasoning.is_empty() => {
                self.append(message)
            }
            _ => Ok(()),
        }
    }

    /// Reads what the agent sends until its process ends.
    async fn serve(
        self: Arc<Self>,
        conn: Arc<Connection>,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
        agent_id: String,
        v2: V2,
    ) {
        // Requests of the agent that are not answered yet, for the agent to take back.
        let mut asked: HashMap<String, CancellationToken> = HashMap::new();
        while let Some(message) = incoming.recv().await {
            // A stopped agent may still have queued notifications.
            if conn.closed.is_cancelled()
                || self.info().engine.agent_id.as_deref() != Some(&agent_id)
            {
                continue;
            }
            match message {
                Incoming::Drain { done } => {
                    let _ = done.send(());
                }
                Incoming::Notification { method, params, at } => {
                    if method == "session/update" {
                        lock(&self.data).agent_turn.arrived = Some(at);
                        let updates = match v2.get() {
                            Some(v2) => lock(v2).update(&params),
                            None => vec![params["update"].clone()],
                        };
                        for update in &updates {
                            if let Err(error) = self.on_update(update) {
                                self.emit(Event::Error { message: error });
                            }
                        }
                    } else if method == "$/cancel_request" {
                        if let Some(taken_back) = asked.remove(&params["requestId"].to_string()) {
                            taken_back.cancel();
                        }
                    }
                }
                Incoming::Request { id, method, params } => {
                    let params = match v2.get() {
                        // Files and terminals are the agent's own business in version 2.
                        Some(_) if method != "session/request_permission" => {
                            let error = format!("Henia does not implement {method}.");
                            conn.respond(id, Err(rpc(-32601, error)));
                            continue;
                        }
                        Some(v2) => lock(v2).permission(&params),
                        None => params,
                    };
                    let taken_back = CancellationToken::new();
                    asked.retain(|_, waiting| !waiting.is_cancelled());
                    asked.insert(id.to_string(), taken_back.clone());
                    let (session, conn) = (self.clone(), conn.clone());
                    tokio::spawn(async move {
                        let result = session.on_request(&method, params, &taken_back).await;
                        taken_back.cancel();
                        conn.respond(id, result);
                    });
                }
            }
        }
    }

    fn on_update(&self, update: &Value) -> Result<(), String> {
        if let Some(updates) = lock(&self.data).agent_turn.importing.as_mut() {
            updates.push(update.clone());
            return Ok(());
        }
        if lock(&self.data).agent_turn.replaying {
            return Ok(());
        }
        // A configuration/load notice is not a new turn. Only activity inside the
        // outstanding prompt can repair a stale terminal summary.
        let live = {
            let data = lock(&self.data);
            data.agent_turn.active
                && data.cancel.as_ref().is_some_and(|c| !c.is_cancelled())
                && matches!(
                    data.info.state,
                    SessionState::Idle | SessionState::Done | SessionState::Error
                )
        };
        if live
            && matches!(
                update["sessionUpdate"].as_str(),
                Some(
                    "agent_message_chunk"
                        | "agent_thought_chunk"
                        | "tool_call"
                        | "tool_call_update"
                )
            )
        {
            self.set_state(SessionState::Running, None);
        }
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            kind @ ("agent_message_chunk" | "agent_thought_chunk") => {
                if kind == "agent_message_chunk" && update["content"]["type"] != "text" {
                    return self.on_tool_update(&json!({
                        "sessionUpdate": "tool_call", "toolCallId": format!("media-{}", new_id()),
                        "title": "Image", "status": "completed",
                        "content": [{ "type": "content", "content": update["content"] }]
                    }));
                }
                let Some(text) = update["content"]["text"].as_str().filter(|t| !t.is_empty())
                else {
                    return Ok(());
                };
                let agent_message = update["messageId"].as_str().map(str::to_string);
                let changed = {
                    let data = lock(&self.data);
                    agent_message.is_some()
                        && data.agent_turn.agent_message.is_some()
                        && data.agent_turn.agent_message != agent_message
                };
                if changed {
                    self.finish_agent_message()?;
                }
                let started = {
                    let mut data = lock(&self.data);
                    data.agent_turn.agent_message =
                        agent_message.or(data.agent_turn.agent_message.take());
                    match data.streaming {
                        Some(_) => None,
                        None => {
                            let id = new_id();
                            data.streaming = Some(Message {
                                role: Role::Assistant,
                                ..blank_message(id.clone())
                            });
                            Some(id)
                        }
                    }
                };
                if let Some(message_id) = started {
                    self.emit(Event::MessageStarted { message_id });
                }
                let event = {
                    let mut data = lock(&self.data);
                    let Some(streaming) = data.streaming.as_mut() else {
                        return Ok(());
                    };
                    let message_id = streaming.id.clone();
                    if kind == "agent_message_chunk" {
                        let offset = streaming.text.len() as u64;
                        streaming.text.push_str(text);
                        Event::TextDelta {
                            offset: Some(offset),
                            message_id,
                            text: text.to_string(),
                        }
                    } else {
                        let offset = streaming.reasoning.len() as u64;
                        streaming.reasoning.push_str(text);
                        Event::ReasoningDelta {
                            offset: Some(offset),
                            message_id,
                            text: text.to_string(),
                        }
                    }
                };
                self.emit(event);
            }
            "tool_call" | "tool_call_update" => self.on_tool_update(update)?,
            "available_commands_update" => {
                let names = update["availableCommands"]
                    .as_array()
                    .map(|list| {
                        list.iter()
                            .filter_map(|c| c["name"].as_str())
                            .map(|n| n.trim_start_matches('/').to_string())
                            .collect()
                    })
                    .unwrap_or_default();
                lock(&self.data).agent_commands = Some(names);
            }
            "plan" => {
                let plan = update["entries"]
                    .as_array()
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|e| {
                                Some(PlanItem {
                                    content: e["content"].as_str()?.to_string(),
                                    status: serde_json::from_value(e["status"].clone()).ok()?,
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.emit(Event::PlanUpdated { plan });
            }
            "config_option_update" => {
                let name = lock(&self.data)
                    .info
                    .engine
                    .agent_name
                    .clone()
                    .unwrap_or_default();
                let mut legacy = HashMap::new();
                self.set_options(parse_options(update, &mut legacy), &name);
            }
            "current_mode_update" => {
                let (mut options, name) = {
                    let data = lock(&self.data);
                    (
                        data.info.engine.options.clone(),
                        data.info.engine.agent_name.clone().unwrap_or_default(),
                    )
                };
                if let (Some(mode), Some(option)) = (
                    update["currentModeId"].as_str(),
                    options
                        .iter_mut()
                        .find(|o| o.category.as_deref() == Some("mode")),
                ) {
                    option.current = mode.to_string();
                    self.set_options(options, &name);
                }
            }
            "usage_update" => {
                if let Some(agent_id) = self.info().engine.agent_id {
                    crate::meters::note_agent_meta(
                        &self.shared.store,
                        &agent_id,
                        update,
                        crate::now_ms(),
                    );
                }
                if let Some(used) = update["used"].as_u64() {
                    let used = u32::try_from(used).unwrap_or(u32::MAX);
                    self.update_info(|info| info.context_tokens = used);
                }
                // The agent's context window for its current model.
                if let Some(size) = update["size"].as_u64().filter(|s| *s > 0) {
                    let size = u32::try_from(size).unwrap_or(u32::MAX);
                    self.update_info(|info| info.context_limit = Some(size));
                }
                let cost = &update["cost"];
                if let (Some(amount), Some("USD")) =
                    (cost["amount"].as_f64(), cost["currency"].as_str())
                {
                    let link = lock(&self.data).agent.clone();
                    if let Some(link) = link {
                        *lock(&link.cost_usd) = Some(amount);
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn on_tool_update(&self, update: &Value) -> Result<(), String> {
        let Some(call_id) = update["toolCallId"].as_str().map(str::to_string) else {
            return Ok(());
        };
        let is_new = !lock(&self.data).agent_turn.tools.contains_key(&call_id);
        let bridge = is_new
            .then(|| {
                crate::bridge::agent_tool(
                    update["name"].as_str().unwrap_or_default(),
                    update["title"].as_str().unwrap_or_default(),
                    &update["rawInput"],
                )
            })
            .flatten();
        if let Some(inner) = bridge {
            // Henia's card comes when Henia runs the call, with its own result.
            lock(&self.data).agent_turn.tools.insert(
                call_id.clone(),
                ToolState {
                    title: update["title"].as_str().unwrap_or("Tool").to_string(),
                    kind: update["kind"].as_str().and_then(tool_kind),
                    raw_input: update["rawInput"].clone(),
                    content: Vec::new(),
                    raw_output: Value::Null,
                    ran: None,
                    finished: false,
                    bridge: Some(inner),
                    shown: false,
                    watch: None,
                    told: None,
                },
            );
        }
        if is_new && bridge.is_none() {
            self.finish_agent_message()?;
            let title = update["title"].as_str().unwrap_or("Tool").to_string();
            let name = update["name"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| title.clone());
            let kind = update["kind"].as_str().and_then(tool_kind);
            let raw_input = update["rawInput"].clone();
            let arguments = arguments_of(&raw_input);
            let message = Message {
                role: Role::Assistant,
                tool_calls: vec![ToolCall {
                    id: call_id.clone(),
                    name: name.clone(),
                    arguments: arguments.clone(),
                }],
                ..blank_message(new_id())
            };
            let message_id = message.id.clone();
            self.append(message)?;
            lock(&self.data).agent_turn.tools.insert(
                call_id.clone(),
                ToolState {
                    title: title.clone(),
                    kind,
                    raw_input,
                    content: Vec::new(),
                    raw_output: Value::Null,
                    ran: None,
                    finished: false,
                    bridge: None,
                    shown: false,
                    watch: None,
                    told: Some(Told {
                        message_id: message_id.clone(),
                        name: name.clone(),
                        title: title.clone(),
                        kind,
                        arguments: arguments.clone(),
                    }),
                },
            );
            self.emit(Event::ToolCallStarted {
                message_id,
                call_id: call_id.clone(),
                name,
                arguments,
                title: Some(title),
                kind,
            });
        }
        let finished = {
            let mut data = lock(&self.data);
            let turn = &mut data.agent_turn;
            let Some(tool) = turn.tools.get_mut(&call_id) else {
                return Ok(());
            };
            if let Some(title) = update["title"].as_str().filter(|t| !t.trim().is_empty()) {
                tool.title = title.to_string();
            }
            if let Some(kind) = update["kind"].as_str().and_then(tool_kind) {
                tool.kind = Some(kind);
            }
            if !update["rawInput"].is_null() {
                tool.raw_input = update["rawInput"].clone();
            }
            if !update["rawOutput"].is_null() {
                tool.raw_output = update["rawOutput"].clone();
            }
            let meta = &update["_meta"];
            if let Some(text) = ["terminal_output", "terminal_output_delta"]
                .iter()
                .find_map(|key| meta[*key]["data"].as_str())
            {
                tool.ran.get_or_insert_default().0.push_str(text);
            }
            // Version 2 may replace all of it.
            if let Some(text) = meta["terminal_snapshot"].as_str() {
                tool.ran.get_or_insert_default().0 = text.to_string();
            }
            if let Some(exit) = meta["terminal_exit"].as_object() {
                tool.ran.get_or_insert_default().1 = exit
                    .get("exit_code")
                    .and_then(Value::as_i64)
                    .and_then(|code| i32::try_from(code).ok());
            }
            if let Some(content) = update["content"].as_array() {
                // A terminal named after its own call is the agent's, not one Henia runs.
                let content: Vec<Value> = content
                    .iter()
                    .filter(|item| item["terminalId"].as_str() != Some(call_id.as_str()))
                    .cloned()
                    .collect();
                tool.content = content.clone();
                for item in &content {
                    if let Some(terminal) = item["terminalId"].as_str() {
                        turn.terminal_calls
                            .insert(terminal.to_string(), call_id.clone());
                    }
                }
            }
            match update["status"].as_str() {
                Some("completed") => Some(None),
                Some("failed") => Some(Some("failed")),
                _ => None,
            }
        };
        self.retell_tool(&call_id, finished.is_some())?;
        self.watch_agent_command(&call_id);
        match finished {
            Some(failure) => self.finish_tool(&call_id, failure),
            None => Ok(()),
        }
    }

    /// Corrects a call in the feed and in the history once the agent says what it is. Input
    /// that arrives piece by piece is not told again until the call ends (`last`).
    fn retell_tool(&self, call_id: &str, last: bool) -> Result<(), String> {
        let (told, message) = {
            let mut data = lock(&self.data);
            let data = &mut *data;
            let Some(tool) = data.agent_turn.tools.get_mut(call_id) else {
                return Ok(());
            };
            let Some(told) = tool.told.as_mut() else {
                return Ok(());
            };
            let arguments = arguments_of(&tool.raw_input);
            let more = arguments != told.arguments && (last || told.arguments == "{}");
            if told.title == tool.title && told.kind == tool.kind && !more {
                return Ok(());
            }
            told.title = tool.title.clone();
            told.kind = tool.kind;
            told.arguments = arguments;
            let message = data
                .messages
                .iter()
                .rev()
                .find(|m| m.id == told.message_id)
                .cloned();
            let event = Event::ToolCallStarted {
                message_id: told.message_id.clone(),
                call_id: call_id.to_string(),
                name: told.name.clone(),
                arguments: told.arguments.clone(),
                title: Some(told.title.clone()),
                kind: told.kind,
            };
            (event, message)
        };
        if let (Some(mut message), Event::ToolCallStarted { arguments, .. }) = (message, &told) {
            for call in message.tool_calls.iter_mut().filter(|c| c.id == call_id) {
                call.arguments = arguments.clone();
            }
            let message = self.scrub_message(message);
            self.shared.store.update_message(&self.id, &message)?;
            let mut data = lock(&self.data);
            if let Some(kept) = data.messages.iter_mut().rev().find(|m| m.id == message.id) {
                *kept = message;
            }
        }
        self.emit(told);
        Ok(())
    }

    /// The agent runs a check itself, not in a terminal of Henia's: the files as they are
    /// before it.
    fn watch_agent_command(&self, call_id: &str) {
        let (line, cwd, arrived) = {
            let data = lock(&self.data);
            let Some(tool) = data.agent_turn.tools.get(call_id) else {
                return;
            };
            if tool.finished || tool.watch.is_some() || tool.bridge.is_some() {
                return;
            }
            let line = match &tool.raw_input["command"] {
                Value::String(line) => line.clone(),
                Value::Array(words) => {
                    let words: Vec<String> = words
                        .iter()
                        .filter_map(|w| w.as_str().map(str::to_string))
                        .collect();
                    let Some((program, args)) = words.split_first() else {
                        return;
                    };
                    crate::evidence_command::from_argv(program, args)
                }
                _ => return,
            };
            let project = PathBuf::from(&data.info.project_path);
            let cwd = ["cwd", "workdir"]
                .iter()
                .find_map(|key| tool.raw_input[*key].as_str())
                .map_or(project.clone(), |cwd| tools::resolve(&project, cwd).0);
            (
                line,
                cwd,
                data.agent_turn.arrived.unwrap_or_else(crate::now_ms),
            )
        };
        let watch = self.evidence_watch_since(
            &line,
            &cwd,
            henia_protocol::EvidenceSource::AgentLog,
            false,
            arrived,
        );
        if let Some(tool) = lock(&self.data).agent_turn.tools.get_mut(call_id) {
            tool.watch = watch;
        }
    }

    /// The agent's own command ended: its exit code, where the tool log has one. A call
    /// that is only `completed` proves nothing.
    fn agent_command_ended(&self, call_id: &str, failed: bool) {
        let (watch, code, at) = {
            let mut data = lock(&self.data);
            let at = data.agent_turn.arrived.unwrap_or_else(crate::now_ms);
            let Some(tool) = data.agent_turn.tools.get_mut(call_id) else {
                return;
            };
            // Henia ran it in a terminal and noted it there.
            let terminal = tool.content.iter().any(|c| c["type"] == "terminal");
            let Some(watch) = tool.watch.take().filter(|_| !terminal) else {
                return;
            };
            let named = tool.ran.as_ref().and_then(|(_, code)| *code);
            let code = named.or_else(|| super::evidence_side::reported_code(&tool.raw_output));
            let code = code.or_else(|| {
                // Claude Code words it: "Exit code 1" and the output.
                let text = tool
                    .content
                    .iter()
                    .find_map(|c| c["content"]["text"].as_str())
                    .filter(|_| failed)?;
                let text = text.trim_start_matches(['`', '\n', ' ']);
                let digits = text.strip_prefix("Exit code ")?;
                digits
                    .split(|c: char| !c.is_ascii_digit())
                    .next()?
                    .parse()
                    .ok()
            });
            (watch, code, at)
        };
        self.evidence_ran_at(watch, code.map_or(Ended::Unknown, Ended::Code), at);
    }

    /// Emits the result of an agent's tool call. `failure` marks it as an error.
    fn finish_tool(&self, call_id: &str, failure: Option<&str>) -> Result<(), String> {
        let bridge = lock(&self.data)
            .agent_turn
            .tools
            .get(call_id)
            .filter(|t| !t.finished)
            .and_then(|t| t.bridge.map(|inner| (inner, t.shown, t.raw_input.clone())));
        match bridge {
            // Henia runs it and closes the card itself.
            Some((_, true, _)) => return Ok(()),
            // A question for a tool's parameters has no card.
            Some((crate::bridge::DESCRIBE, false, _)) => {}
            // The agent ended it before calling Henia: its card shows what it reported.
            Some((inner, false, raw_input)) => {
                let call = ToolCall {
                    id: call_id.to_string(),
                    name: inner.to_string(),
                    arguments: crate::bridge::agent_arguments(&raw_input).to_string(),
                };
                self.show_bridge_call(&call)?;
            }
            None => {}
        }
        self.agent_command_ended(call_id, failure.is_some());
        // Files the agent changed itself: what they were, as it reports, is the point.
        let edits: Vec<(String, Option<Option<String>>)> = lock(&self.data)
            .agent_turn
            .tools
            .get(call_id)
            .filter(|t| !t.finished)
            .map(|t| {
                t.content
                    .iter()
                    .filter(|c| c["type"] == "diff")
                    .filter_map(|c| {
                        let path = c["path"].as_str()?.to_string();
                        let old = if c["patch"].is_string() {
                            acp_v2::text_before(c, |path| fs::read_to_string(path).ok())
                        } else {
                            Some(c["oldText"].as_str().map(str::to_string))
                        };
                        Some((path, old))
                    })
                    .collect()
            })
            .unwrap_or_default();
        for (path, old) in &edits {
            // Without the text from before there is nothing to go back to.
            if let Some(old) = old {
                self.checkpoint_before(path, Some(old.as_deref()));
                self.checkpoint_after(path);
            }
            self.note_edit(path);
        }
        let (result, is_error) = {
            let mut data = lock(&self.data);
            let project = PathBuf::from(&data.info.project_path);
            let link = data.agent.clone();
            let Some(tool) = data.agent_turn.tools.get_mut(call_id) else {
                return Ok(());
            };
            if tool.finished {
                return Ok(());
            }
            tool.finished = true;
            if let Some(link) = &link {
                lock(&link.grants).retain(|g| g.call_id != call_id);
            }
            let result = tool_result(
                &project,
                &self.shared.data_dir,
                &self.id,
                tool,
                link.as_deref(),
            );
            let reported = failure.is_some_and(|f| f == "failed");
            let kind = crate::telemetry::Tool::of_acp(tool.kind);
            data.stats.tool(kind, failure.is_some());
            match (failure, &result) {
                // An interrupted call that produced nothing says why.
                (Some(reason), ToolResult::Text { text }) if text.is_empty() && !reported => (
                    ToolResult::Text {
                        text: reason.to_string(),
                    },
                    true,
                ),
                _ => (result, failure.is_some()),
            }
        };
        // The agent saved to long-term memory itself: a new reading of its records and limit.
        let title = lock(&self.data)
            .agent_turn
            .tools
            .get(call_id)
            .map(|t| t.title.clone())
            .unwrap_or_default();
        if crate::memory::is_save(&title) && crate::memory::connected(&self.shared) {
            let text = match &result {
                ToolResult::Text { text } => text.as_str(),
                _ => "",
            };
            crate::memory::after_save(&self.shared, if is_error { Err(text) } else { Ok(()) });
        }
        self.emit(Event::ToolCallFinished {
            call_id: call_id.to_string(),
            result: result.clone(),
            is_error,
        });
        self.append(Message {
            role: Role::Tool,
            tool_call_id: Some(call_id.to_string()),
            tool_result: Some(result),
            is_error,
            ..blank_message(new_id())
        })
    }

    /// The agent's own report of a call of `inner` that Henia has not run yet, taken for
    /// the call that comes in now: the one with the same arguments, else the oldest.
    pub(super) fn claim_bridge_call(&self, inner: &str, args: &Value) -> Option<String> {
        let mut data = lock(&self.data);
        let open: Vec<(&String, &ToolState)> = data
            .agent_turn
            .tools
            .iter()
            .filter(|(_, t)| t.bridge == Some(inner) && !t.shown && !t.finished)
            .collect();
        let id = open
            .iter()
            .find(|(_, t)| crate::bridge::agent_arguments(&t.raw_input) == *args)
            .or_else(|| open.first())
            .map(|(id, _)| (*id).clone())?;
        if let Some(tool) = data.agent_turn.tools.get_mut(&id) {
            tool.shown = true;
        }
        Some(id)
    }

    /// Henia ran the agent's call: what the agent reports of it later changes nothing.
    pub(super) fn bridge_call_done(&self, call_id: &str) {
        if let Some(tool) = lock(&self.data).agent_turn.tools.get_mut(call_id) {
            tool.finished = true;
            tool.shown = true;
        }
    }

    /// `taken_back` is cancelled when the agent no longer waits for the answer.
    async fn on_request(
        self: &Arc<Self>,
        method: &str,
        params: Value,
        taken_back: &CancellationToken,
    ) -> Result<Value, RpcError> {
        match method {
            "session/request_permission" => Ok(self.agent_permission(&params, taken_back).await),
            "fs/read_text_file" => self.fs_read(&params).await,
            "fs/write_text_file" => self.fs_write(&params).await,
            "terminal/create" => self.terminal_create(&params).await,
            "terminal/output" => {
                let terminal = self.terminal(&params)?;
                let (output, truncated) = lock(&terminal.output).clone();
                let mut result = json!({ "output": output, "truncated": truncated });
                if let Some(code) = *lock(&terminal.exit) {
                    result["exitStatus"] = json!({ "exitCode": code, "signal": null });
                }
                Ok(result)
            }
            "terminal/wait_for_exit" => {
                let terminal = self.terminal(&params)?;
                terminal.exited.cancelled().await;
                let code = lock(&terminal.exit).flatten();
                Ok(json!({ "exitCode": code, "signal": null }))
            }
            "terminal/kill" => {
                let terminal = self.terminal(&params)?;
                terminal.kill.cancel();
                terminal.exited.cancelled().await;
                Ok(json!({}))
            }
            "terminal/release" => {
                let terminal = self.terminal(&params)?;
                terminal.kill.cancel();
                if let Some(link) = lock(&self.data).agent.clone() {
                    let id = params["terminalId"].as_str().unwrap_or_default();
                    lock(&link.terminals).remove(id);
                }
                Ok(json!({}))
            }
            _ => Err(rpc(-32601, format!("Henia does not implement {method}."))),
        }
    }

    /// Asks the user, or answers from the permission mode and rules, and returns the
    /// option the agent offered that matches.
    async fn agent_permission(
        self: &Arc<Self>,
        params: &Value,
        taken_back: &CancellationToken,
    ) -> Value {
        let call = &params["toolCall"];
        let call_id = call["toolCallId"].as_str().unwrap_or_default().to_string();
        // The request may carry details the earlier tool_call did not.
        if !call_id.is_empty() {
            let _ = self.on_tool_update(call);
        }
        // A call of Henia's own tool: Henia asks its own questions when it runs it.
        let bridged = lock(&self.data)
            .agent_turn
            .tools
            .get(&call_id)
            .is_some_and(|t| t.bridge.is_some())
            || crate::bridge::agent_tool(
                call["name"].as_str().unwrap_or_default(),
                call["title"].as_str().unwrap_or_default(),
                &call["rawInput"],
            )
            .is_some();
        if bridged {
            let allow = params["options"].as_array().and_then(|options| {
                ["allow_once", "allow_always"].iter().find_map(|kind| {
                    options
                        .iter()
                        .find(|o| o["kind"] == *kind)
                        .and_then(|o| o["optionId"].as_str())
                })
            });
            return match allow {
                Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            };
        }
        let (title, kind, raw_input) = {
            let data = lock(&self.data);
            match data.agent_turn.tools.get(&call_id) {
                Some(tool) => (tool.title.clone(), tool.kind, tool.raw_input.clone()),
                None => (
                    call["title"].as_str().unwrap_or("Action").to_string(),
                    call["kind"].as_str().and_then(tool_kind),
                    call["rawInput"].clone(),
                ),
            }
        };
        let options = params["options"].as_array().cloned().unwrap_or_default();
        let pick = |kinds: &[&str]| {
            kinds.iter().find_map(|kind| {
                options
                    .iter()
                    .find(|o| o["kind"] == *kind)
                    .and_then(|o| o["optionId"].as_str())
            })
        };
        let command = command_of(&raw_input);
        let path = call["locations"][0]["path"]
            .as_str()
            .or_else(|| raw_input["path"].as_str())
            .or_else(|| raw_input["file_path"].as_str())
            .map(str::to_string);
        let permission_kind = match kind {
            Some(ToolCallKind::Execute) => PermissionKind::Command,
            Some(ToolCallKind::Read | ToolCallKind::Search | ToolCallKind::Fetch) => {
                PermissionKind::ReadOutside
            }
            _ => PermissionKind::Edit,
        };
        let (mode, project) = {
            let data = lock(&self.data);
            (data.info.permission_mode, data.info.project_path.clone())
        };
        let rules = self.shared.store.rules(&project).unwrap_or_default();
        // Without a path or a declared edit, an edit is not approved on the mode alone.
        let (named_paths, paths_valid) = {
            let mut named = Vec::new();
            let mut valid = true;
            if let Some(locations) = call.get("locations") {
                match locations.as_array() {
                    Some(locations) => {
                        for location in locations {
                            match location["path"].as_str() {
                                Some(path) if !path.trim().is_empty() => named.push(path),
                                _ => valid = false,
                            }
                        }
                    }
                    None => valid = false,
                }
            }
            for field in ["path", "file_path"] {
                if let Some(value) = raw_input.get(field) {
                    match value.as_str() {
                        Some(path) if !path.trim().is_empty() => named.push(path),
                        _ => valid = false,
                    }
                }
            }
            (named, valid)
        };
        let paths_complete = paths_valid && !named_paths.is_empty();
        let inside = paths_complete
            && named_paths
                .iter()
                .all(|p| self.edit_allowed_area(&project, p));
        // Reading in the project, an added folder or the session's attachments needs no question.
        // Only a plain read, and only when every path it names is inside: a search or a fetch
        // still asks, and so does a call whose paths are missing.
        let read_inside =
            permission_kind == PermissionKind::ReadOutside && kind == Some(ToolCallKind::Read) && {
                let roots = self.roots();
                paths_complete
                    && named_paths
                        .iter()
                        .all(|p| tools::resolve_within(Path::new(&project), &roots, p).1)
            };
        let removal = match command.clone() {
            Some(line) if permission_kind == PermissionKind::Command => {
                let folder = tools::resolve(
                    Path::new(&project),
                    raw_input["cwd"].as_str().unwrap_or(&project),
                )
                .0;
                tokio::task::spawn_blocking(move || crate::removal::rehearse(&line, &folder))
                    .await
                    .unwrap_or_default()
            }
            _ => None,
        };
        // The agent takes only "allow" or "reject" and no reason, so a deletion that would
        // reach through a link goes to the user whatever the mode would allow.
        let through_link = removal.as_ref().and_then(crate::removal::refusal).is_some();
        let auto = match (mode, permission_kind) {
            (PermissionMode::FullAccess, _) => Some(true),
            (_, PermissionKind::ReadOutside) if read_inside => Some(true),
            (PermissionMode::Plan, PermissionKind::Edit | PermissionKind::Command) => Some(false),
            (PermissionMode::Auto, _) => self
                .acp_auto(
                    &call_id,
                    &title,
                    permission_kind,
                    match permission_kind {
                        PermissionKind::Command => {
                            // A command elsewhere than the project stays risky in auto mode.
                            tools::resolve(
                                Path::new(&project),
                                raw_input["cwd"].as_str().unwrap_or(&project),
                            )
                            .1
                        }
                        _ => inside && kind == Some(ToolCallKind::Edit),
                    },
                    command.as_deref(),
                    path.as_deref(),
                    &project,
                    &rules,
                )
                .then_some(true),
            (_, PermissionKind::Command)
                if command
                    .as_ref()
                    .is_some_and(|c| rules.iter().any(|r| rule_matches(r, c))) =>
            {
                Some(true)
            }
            (PermissionMode::AcceptEdits, PermissionKind::Edit)
                if inside && kind == Some(ToolCallKind::Edit) =>
            {
                Some(true)
            }
            _ => None,
        };
        let auto = auto.filter(|allow| !(*allow && through_link));
        // Only a call declared as an edit or a command can cover Henia's write or terminal.
        let grant = matches!(
            (permission_kind, kind),
            (PermissionKind::Edit, Some(ToolCallKind::Edit))
                | (PermissionKind::Command, Some(ToolCallKind::Execute))
        )
        .then(|| Grant {
            call_id: call_id.clone(),
            kind: permission_kind,
            path: path
                .as_ref()
                .map(|p| tools::resolve(Path::new(&project), p).0),
            command: command.clone(),
            cwd: tools::resolve(
                Path::new(&project),
                raw_input["cwd"].as_str().unwrap_or(&project),
            )
            .0,
        });
        // "Always" is kept by Henia with the same rules as its own engine, never by the agent.
        let can_always = match permission_kind {
            PermissionKind::Command => command.is_some(),
            PermissionKind::Edit => inside,
            PermissionKind::ReadOutside
            | PermissionKind::Tool
            | PermissionKind::Site
            | PermissionKind::Internet
            | PermissionKind::Scope
            | PermissionKind::Secret
            | PermissionKind::Budget
            | PermissionKind::Hardware
            | PermissionKind::Promise => false,
        };
        let decision = match auto {
            Some(true) => Some(PermissionDecision::AllowOnce),
            Some(false) => Some(PermissionDecision::Deny),
            None => {
                let mut seen = HashSet::new();
                let paths = named_paths
                    .iter()
                    .copied()
                    .filter(|p| seen.insert(*p))
                    .map(str::to_string)
                    .collect();
                let request = PermissionRequest {
                    request_id: new_id(),
                    call_id,
                    tool: title.clone(),
                    kind: permission_kind,
                    command,
                    path,
                    paths,
                    paths_incomplete: matches!(kind, Some(ToolCallKind::Edit | ToolCallKind::Read))
                        && !paths_complete,
                    can_always,
                    // Version 2 words the question apart from the call it is about.
                    title: Some(params["title"].as_str().map_or(title, str::to_string)),
                    scope: None,
                    secret: None,
                    removal,
                };
                let decision = self.ask_user_until(request, taken_back).await;
                if let Some(PermissionDecision::AllowAlways { prefix }) = &decision {
                    match (permission_kind, &grant) {
                        (
                            PermissionKind::Command,
                            Some(Grant {
                                command: Some(command),
                                ..
                            }),
                        ) => {
                            let prefix = prefix
                                .clone()
                                .filter(|p| !p.trim().is_empty())
                                .unwrap_or_else(|| default_prefix(command));
                            let _ = self.shared.store.add_rule(&project, prefix.trim());
                        }
                        (PermissionKind::Edit, _) if can_always => {
                            let _ = self.set_permission_mode(PermissionMode::AcceptEdits);
                        }
                        _ => {}
                    }
                }
                if matches!(
                    decision,
                    Some(PermissionDecision::AllowOnce | PermissionDecision::AllowAlways { .. })
                ) {
                    if let Some(link) = lock(&self.data).agent.clone() {
                        lock(&link.grants).extend(grant);
                    }
                }
                decision
            }
        };
        let option = match decision {
            None => return json!({ "outcome": { "outcome": "cancelled" } }),
            Some(PermissionDecision::AllowOnce) => pick(&["allow_once", "allow_always"]),
            // Henia remembers the choice itself, so the agent is only told "this time".
            Some(PermissionDecision::AllowAlways { .. }) => pick(&["allow_once", "allow_always"]),
            Some(PermissionDecision::Deny | PermissionDecision::Modify { .. }) => {
                pick(&["reject_once", "reject_always"])
            }
        };
        match option {
            Some(id) => json!({ "outcome": { "outcome": "selected", "optionId": id } }),
            None => json!({ "outcome": { "outcome": "cancelled" } }),
        }
    }

    /// Shows a permission request and waits for the answer. `None` when the turn stopped.
    pub(super) async fn ask_user(&self, request: PermissionRequest) -> Option<PermissionDecision> {
        self.ask_user_until(request, &CancellationToken::new())
            .await
    }

    /// `ask_user` that also ends without an answer when `taken_back` is cancelled.
    async fn ask_user_until(
        &self,
        request: PermissionRequest,
        taken_back: &CancellationToken,
    ) -> Option<PermissionDecision> {
        let waiting = lock(&self.data).cancel.clone().unwrap_or_default();
        let _one_at_a_time = tokio::select! {
            turn = self.ask_lock.lock() => turn,
            _ = waiting.cancelled() => return None,
            _ = taken_back.cancelled() => return None,
        };
        let (answer, answered) = tokio::sync::oneshot::channel();
        let cancel = {
            let mut data = lock(&self.data);
            data.pending = Some((request.clone(), answer));
            data.cancel.clone().unwrap_or_default()
        };
        self.set_state(SessionState::WaitingForUser, None);
        self.emit(Event::PermissionRequested { request });
        let decision = tokio::select! {
            decision = answered => decision.ok(),
            _ = cancel.cancelled() => None,
            _ = taken_back.cancelled() => None,
        };
        let running = {
            let mut data = lock(&self.data);
            data.pending = None;
            data.cancel.is_some()
        };
        self.set_state(
            if running {
                SessionState::Running
            } else {
                SessionState::Idle
            },
            None,
        );
        decision
    }

    /// Inside the project and not a file that makes git run code.
    fn edit_allowed_area(&self, project: &str, path: &str) -> bool {
        let root = PathBuf::from(project);
        let extra = self.roots();
        let (resolved, inside) = tools::resolve_within(&root, &extra, path);
        // `.git` is off limits in every root, the extra ones too.
        inside
            && !std::iter::once(root.as_path())
                .chain(extra.iter().map(PathBuf::as_path))
                .any(|r| is_sensitive(r, &resolved))
    }

    /// The `auto` mode's rules for an external agent's action, logged with the reason. There
    /// is no judge here: what the rules do not allow goes to the user.
    #[allow(clippy::too_many_arguments)]
    fn acp_auto(
        &self,
        call_id: &str,
        tool: &str,
        kind: PermissionKind,
        inside: bool,
        command: Option<&str>,
        path: Option<&str>,
        project: &str,
        rules: &[String],
    ) -> bool {
        use crate::auto::Class;
        let class = match (kind, command) {
            (PermissionKind::Command, Some(_)) if !inside => {
                Class::Risky("runs in a folder outside the project".into())
            }
            (PermissionKind::Command, Some(command)) => {
                crate::auto::classify_command(command, Path::new(project), rules)
            }
            (PermissionKind::Edit, _) if inside => Class::Safe("an edit inside the project".into()),
            (PermissionKind::Command, None) => {
                Class::Risky("a command without a command line".into())
            }
            _ => Class::Risky("outside the project".into()),
        };
        let (allowed, reason) = match class {
            Class::Safe(reason) => (true, reason),
            Class::Risky(reason) | Class::Unclear(reason) => (false, reason),
        };
        self.emit(Event::AutoDecided {
            decision: henia_protocol::AutoDecision {
                call_id: call_id.into(),
                tool: tool.into(),
                command: command.map(str::to_string),
                path: path.map(str::to_string),
                outcome: if allowed {
                    henia_protocol::AutoOutcome::Allowed
                } else {
                    henia_protocol::AutoOutcome::Asked
                },
                decided_by: henia_protocol::AutoDecider::Rules,
                reason,
            },
        });
        self.record_auto(self.permission_tool("", kind), allowed);
        allowed
    }

    /// Whether a file or terminal action the agent asks Henia to perform may run. An
    /// "allow" the user gave in this turn to the agent's request for the same file or the
    /// same command covers it once. `rules_apply` is false when the command line shown is
    /// not exactly what runs, so prefix rules cannot vouch for it.
    async fn client_action(
        &self,
        kind: PermissionKind,
        inside: bool,
        command: Option<String>,
        path: Option<String>,
        cwd: Option<PathBuf>,
        rules_apply: bool,
    ) -> Result<(), RpcError> {
        let (mode, project, link) = {
            let data = lock(&self.data);
            (
                data.info.permission_mode,
                data.info.project_path.clone(),
                data.agent.clone(),
            )
        };
        let target = path
            .as_ref()
            .map(|p| tools::resolve(Path::new(&project), p).0);
        let granted = || {
            let Some(link) = &link else { return false };
            let mut grants = lock(&link.grants);
            let matching = grants.iter().position(|g| {
                g.kind == kind
                    && match kind {
                        PermissionKind::Edit => target.is_some() && g.path == target,
                        PermissionKind::Command => {
                            command.is_some()
                                && g.command.as_deref().map(str::trim)
                                    == command.as_deref().map(str::trim)
                                && cwd.as_ref() == Some(&g.cwd)
                        }
                        PermissionKind::ReadOutside
                        | PermissionKind::Tool
                        | PermissionKind::Site
                        | PermissionKind::Internet
                        | PermissionKind::Scope
                        | PermissionKind::Secret
                        | PermissionKind::Budget
                        | PermissionKind::Hardware
                        | PermissionKind::Promise => false,
                    }
            });
            matching.map(|i| grants.remove(i)).is_some()
        };
        let removal = match (&command, &cwd) {
            (Some(line), Some(folder)) if kind == PermissionKind::Command => {
                let (line, folder) = (line.clone(), folder.clone());
                tokio::task::spawn_blocking(move || crate::removal::rehearse(&line, &folder))
                    .await
                    .unwrap_or_default()
            }
            _ => None,
        };
        let refusal = removal.as_ref().and_then(crate::removal::refusal);
        // The user already saw this deletion on the card of the agent's request.
        if refusal.is_some() && inside && mode != PermissionMode::Plan && granted() {
            return Ok(());
        }
        let rules = self.shared.store.rules(&project).unwrap_or_default();
        let allowed = match (mode, kind) {
            (PermissionMode::FullAccess, _) => true,
            (_, PermissionKind::ReadOutside) => false,
            (PermissionMode::Plan, _) => {
                return Err(rpc(-32000, "The session is in plan mode (read only)."));
            }
            // A command line that is not exactly what runs is never judged safe.
            (PermissionMode::Auto, _)
                if (rules_apply || kind == PermissionKind::Edit)
                    && self.acp_auto(
                        "",
                        "",
                        kind,
                        inside,
                        command.as_deref(),
                        path.as_deref(),
                        &project,
                        &rules,
                    ) =>
            {
                true
            }
            (PermissionMode::Auto, _) => inside && granted(),
            (_, PermissionKind::Command)
                if rules_apply
                    && command
                        .as_ref()
                        .is_some_and(|c| rules.iter().any(|r| rule_matches(r, c))) =>
            {
                true
            }
            (PermissionMode::AcceptEdits, PermissionKind::Edit) if inside => true,
            _ if inside => granted(),
            _ => false,
        };
        if allowed {
            return match refusal {
                Some(why) => Err(rpc(-32000, why)),
                None => Ok(()),
            };
        }
        let request = PermissionRequest {
            request_id: new_id(),
            call_id: String::new(),
            tool: match kind {
                PermissionKind::Command => "terminal/create",
                PermissionKind::Edit => "fs/write_text_file",
                PermissionKind::ReadOutside
                | PermissionKind::Tool
                | PermissionKind::Site
                | PermissionKind::Internet
                | PermissionKind::Scope
                | PermissionKind::Secret
                | PermissionKind::Budget
                | PermissionKind::Hardware
                | PermissionKind::Promise => "fs/read_text_file",
            }
            .into(),
            kind,
            command,
            path,
            paths: Vec::new(),
            paths_incomplete: false,
            can_always: false,
            title: None,
            scope: None,
            secret: None,
            removal,
        };
        match self.ask_user(request).await {
            Some(PermissionDecision::AllowOnce | PermissionDecision::AllowAlways { .. }) => Ok(()),
            _ => Err(rpc(-32000, "The user did not allow this action.")),
        }
    }

    async fn fs_read(&self, params: &Value) -> Result<Value, RpcError> {
        let path = params["path"]
            .as_str()
            .ok_or_else(|| rpc(-32602, "path is missing"))?;
        let project = PathBuf::from(&lock(&self.data).info.project_path);
        let (resolved, inside) = tools::resolve_within(&project, &self.roots(), path);
        if !inside {
            self.client_action(
                PermissionKind::ReadOutside,
                false,
                None,
                Some(path.to_string()),
                None,
                false,
            )
            .await?;
        }
        let text = fs::read_to_string(&resolved)
            .map_err(|e| rpc(-32002, format!("Cannot read {path}: {e}")))?;
        let start = params["line"].as_u64().unwrap_or(1).max(1) as usize - 1;
        let content = match params["limit"].as_u64() {
            None if start == 0 => text,
            limit => text
                .split_inclusive('\n')
                .skip(start)
                .take(limit.map_or(usize::MAX, |l| l as usize))
                .collect(),
        };
        Ok(json!({ "content": content }))
    }

    async fn fs_write(&self, params: &Value) -> Result<Value, RpcError> {
        let path = params["path"]
            .as_str()
            .ok_or_else(|| rpc(-32602, "path is missing"))?;
        let content = params["content"]
            .as_str()
            .ok_or_else(|| rpc(-32602, "content is missing"))?;
        let project = lock(&self.data).info.project_path.clone();
        let inside = self.edit_allowed_area(&project, path);
        self.claim(path).map_err(|conflict| rpc(-32000, conflict))?;
        self.client_action(
            PermissionKind::Edit,
            inside,
            None,
            Some(path.to_string()),
            None,
            false,
        )
        .await?;
        let resolved = tools::resolve(Path::new(&project), path).0;
        self.checkpoint_before(path, None);
        if let Some(parent) = resolved.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| rpc(-32603, format!("Cannot create the folder for {path}: {e}")))?;
        }
        fs::write(&resolved, content)
            .map_err(|e| rpc(-32603, format!("Cannot write {path}: {e}")))?;
        self.checkpoint_after(path);
        Ok(json!({}))
    }

    fn terminal(&self, params: &Value) -> Result<Arc<Terminal>, RpcError> {
        let id = params["terminalId"].as_str().unwrap_or_default();
        let link = lock(&self.data).agent.clone();
        link.and_then(|l| lock(&l.terminals).get(id).cloned())
            .ok_or_else(|| rpc(-32602, format!("Unknown terminal {id}.")))
    }

    async fn terminal_create(self: &Arc<Self>, params: &Value) -> Result<Value, RpcError> {
        let program = params["command"]
            .as_str()
            .ok_or_else(|| rpc(-32602, "command is missing"))?;
        let args: Vec<String> = params["args"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let env: Vec<(String, String)> = params["env"]
            .as_array()
            .map(|vars| {
                vars.iter()
                    .filter_map(|v| {
                        Some((
                            v["name"].as_str()?.to_string(),
                            v["value"].as_str()?.to_string(),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let project = lock(&self.data).info.project_path.clone();
        let cwd = params["cwd"].as_str().unwrap_or(&project).to_string();
        // Asked about and run in the same folder: a relative one is the project's.
        let (run_in, cwd_inside) = tools::resolve(Path::new(&project), &cwd);
        let mut line = std::iter::once(program.to_string())
            .chain(args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ");
        // Prefix rules are checked on a command line. That line is what runs only when the
        // program and its arguments are plain words and no environment is added.
        let plain =
            |w: &str| !w.is_empty() && !w.contains(char::is_whitespace) && !w.contains(['"', '\'']);
        let rules_apply = env.is_empty()
            && (args.is_empty() || (plain(program) && args.iter().all(|a| plain(a))));
        if !env.is_empty() {
            let names: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            line = format!("{} {line}", names.join(" "));
        }
        self.client_action(
            PermissionKind::Command,
            cwd_inside,
            Some(line),
            None,
            Some(run_in.clone()),
            rules_apply,
        )
        .await?;

        let mut command = if args.is_empty() {
            tools::shell_command(program)
        } else {
            let resolved = if Path::new(program).is_absolute() {
                PathBuf::from(program)
            } else {
                SearchPath::system()
                    .find(program)
                    .unwrap_or_else(|| PathBuf::from(program))
            };
            let mut command = Command::new(resolved);
            command.args(&args);
            crate::process::hide_window(&mut command);
            command
        };
        // The agent's variables go in first: they are not for what isolates the command.
        command.envs(env);
        let mut command = (self.sandbox().command(command).await).map_err(|e| rpc(-32603, e))?;
        crate::process::for_session(&mut command, &self.id);
        command
            .current_dir(&run_in)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child =
            crate::process::spawn(&mut command, henia_protocol::ProcessKind::Command, program)
                .map_err(|e| rpc(-32603, format!("Cannot run {program}: {e}")))?;
        let id = format!("term_{}", new_id());
        let app = {
            let session = self.clone();
            crate::apps::watch(child.id(), Arc::new(move |event| session.emit(event)))
        };
        // What runs, not what the agent calls it. The environment may hold secrets.
        let ran = crate::evidence_command::from_argv(program, &args);
        let mut watch = self.evidence_watch(
            &ran,
            &run_in,
            henia_protocol::EvidenceSource::Tool,
            cfg!(windows) && args.is_empty(),
        );
        let terminal = Arc::new(Terminal {
            output: Mutex::default(),
            limit: params["outputByteLimit"]
                .as_u64()
                .map_or(1_000_000, |l| l as usize),
            exit: Mutex::default(),
            exited: CancellationToken::new(),
            kill: CancellationToken::new(),
            app,
        });
        let link = lock(&self.data)
            .agent
            .clone()
            .ok_or_else(|| rpc(-32603, "The agent is not connected."))?;
        lock(&link.terminals).insert(id.clone(), terminal.clone());

        let mut pumps = Vec::new();
        for (reader, stream) in [
            (
                child
                    .stdout
                    .take()
                    .map(|r| Box::new(r) as Box<dyn AsyncRead + Unpin + Send>),
                OutputStream::Stdout,
            ),
            (
                child
                    .stderr
                    .take()
                    .map(|r| Box::new(r) as Box<dyn AsyncRead + Unpin + Send>),
                OutputStream::Stderr,
            ),
        ] {
            if let Some(reader) = reader {
                pumps.push(tokio::spawn(self.clone().pump(
                    reader,
                    stream,
                    id.clone(),
                    terminal.clone(),
                )));
            }
        }
        let pid = child.id();
        let waiter = terminal.clone();
        let session = self.clone();
        tokio::spawn(async move {
            let code = tokio::select! {
                status = child.wait() => status.ok().and_then(|s| s.code()),
                _ = waiter.kill.cancelled() => {
                    if let Some(pid) = pid {
                        tools::kill_tree(pid).await;
                    }
                    let _ = child.kill().await;
                    None
                }
            };
            if let Some(app) = &waiter.app {
                app.end();
            }
            for pump in pumps {
                let abort = pump.abort_handle();
                if tokio::time::timeout(Duration::from_secs(2), pump)
                    .await
                    .is_err()
                {
                    abort.abort();
                }
            }
            if let Some(watch) = watch.take() {
                let ended = code.map_or(Ended::Unknown, Ended::Code);
                // Kept before the agent hears of the end: it may finish the turn at once.
                let _ =
                    tokio::task::spawn_blocking(move || session.evidence_ran(watch, ended)).await;
            }
            *lock(&waiter.exit) = Some(code);
            waiter.exited.cancel();
        });
        Ok(json!({ "terminalId": id }))
    }

    async fn pump(
        self: Arc<Self>,
        mut reader: Box<dyn AsyncRead + Unpin + Send>,
        stream: OutputStream,
        terminal_id: String,
        terminal: Arc<Terminal>,
    ) {
        let mut buffer = [0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let read = match reader.read(&mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            pending.extend_from_slice(&buffer[..read]);
            let complete = match std::str::from_utf8(&pending) {
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => pending.len(),
            };
            let chunk = String::from_utf8_lossy(&pending[..complete]).into_owned();
            pending.drain(..complete);
            if chunk.is_empty() {
                continue;
            }
            if let Some(app) = &terminal.app {
                app.output(&chunk);
            }
            {
                let mut output = lock(&terminal.output);
                output.0.push_str(&chunk);
                if output.0.len() > terminal.limit {
                    // Drop from the start, at a character boundary.
                    let mut cut = output.0.len() - terminal.limit;
                    while !output.0.is_char_boundary(cut) {
                        cut += 1;
                    }
                    output.0.drain(..cut);
                    output.1 = true;
                }
            }
            let call_id = lock(&self.data)
                .agent_turn
                .terminal_calls
                .get(&terminal_id)
                .cloned()
                .unwrap_or_else(|| terminal_id.clone());
            self.emit(Event::ToolCallOutput {
                call_id,
                stream,
                chunk,
            });
        }
    }
}

fn tool_kind(kind: &str) -> Option<ToolCallKind> {
    serde_json::from_value(Value::String(kind.to_string())).ok()
}

fn arguments_of(raw_input: &Value) -> String {
    if raw_input.is_null() {
        "{}".to_string()
    } else {
        raw_input.to_string()
    }
}

fn command_of(raw_input: &Value) -> Option<String> {
    match &raw_input["command"] {
        Value::String(command) => Some(command.clone()),
        Value::Array(words) => Some(
            words
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" "),
        ),
        _ => None,
    }
}

/// The result of a finished tool call: a diff, the terminal it ran in, or its text.
fn tool_result(
    project: &Path,
    data_dir: &Path,
    session_id: &str,
    tool: &ToolState,
    link: Option<&AgentLink>,
) -> ToolResult {
    let content: Vec<Value> = tool
        .content
        .iter()
        .filter(|item| item["type"] == "content")
        .map(|item| item["content"].clone())
        .collect();
    let conversation = link.map(|link| link.acp_session.as_str());
    let mut diffs = Vec::new();
    let mut texts = Vec::new();
    let mut paths = Vec::new();
    let mut command = None;
    // A diff with no old text is a new file: its path and text.
    let mut created = None;
    for item in &tool.content {
        match item["type"].as_str() {
            Some("diff") => {
                let path = item["path"].as_str().unwrap_or_default();
                let shown = Path::new(path)
                    .strip_prefix(project)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| path.to_string());
                if let Some(hunks) = item["patch"].as_str() {
                    // The path a moved file left: its new one has the changes.
                    if item["moved_to"].is_null() {
                        if item["operation"] == "add" {
                            created = Some((shown.clone(), acp_v2::added_text(hunks)));
                        }
                        diffs.push(format!("--- a/{shown}\n+++ b/{shown}\n{hunks}"));
                    }
                    paths.push(shown);
                    continue;
                }
                let old = item["oldText"].as_str().unwrap_or_default();
                let new = item["newText"].as_str().unwrap_or_default();
                if item["oldText"].is_null() {
                    created = Some((shown.clone(), new.to_string()));
                }
                diffs.push(
                    TextDiff::from_lines(old, new)
                        .unified_diff()
                        .header(&format!("a/{shown}"), &format!("b/{shown}"))
                        .to_string(),
                );
                paths.push(shown);
            }
            Some("terminal") => {
                let id = item["terminalId"].as_str().unwrap_or_default();
                if let Some(terminal) = link.and_then(|l| lock(&l.terminals).get(id).cloned()) {
                    let (output, truncated) = lock(&terminal.output).clone();
                    let exit_code = lock(&terminal.exit).flatten();
                    command = Some((output, exit_code, truncated));
                }
            }
            _ => {
                if let Some(text) = item["content"]["text"]
                    .as_str()
                    .or_else(|| item["content"]["resource"]["text"].as_str())
                {
                    texts.push(text.to_string());
                }
            }
        }
    }
    if command.is_none() {
        command = tool
            .ran
            .clone()
            .map(|(output, exit_code)| (output, exit_code, false));
    }
    let mut media_content = content;
    if tool.kind == Some(ToolCallKind::Read)
        || matches!(
            tool.title.to_ascii_lowercase().as_str(),
            "read" | "view_image" | "view image"
        )
    {
        crate::agent_media::hide_attachment_read(
            project,
            data_dir,
            session_id,
            &tool.raw_input,
            &mut media_content,
        );
    }
    if let Some((output, _, _)) = &command {
        media_content.push(serde_json::json!({"type":"text","text":output}));
    }
    let media_text = command
        .as_ref()
        .map(|(output, _, _)| output.clone())
        .unwrap_or_else(|| texts.join("\n"));
    if let Some(result) = crate::agent_media::result(
        project,
        data_dir,
        session_id,
        &media_content,
        &tool.raw_output,
        conversation,
        media_text,
    ) {
        return result;
    }
    // A single new file goes to the file widget, as Henia's own write_file does.
    if let (1, Some((path, content))) = (diffs.len(), created) {
        let diff = diffs.concat();
        return tools::file_view(
            &path,
            FileAction::Created,
            content.len() as u64,
            Some(&content),
            Some(diff.clone()),
            format!("Created {path}\n{diff}"),
        );
    }
    if !diffs.is_empty() {
        return ToolResult::Diff {
            path: paths.join(", "),
            diff: diffs.concat(),
        };
    }
    if let Some((output, exit_code, truncated)) = command {
        return ToolResult::Command {
            output,
            exit_code,
            timed_out: false,
            truncated,
        };
    }
    if texts.is_empty() && !tool.raw_output.is_null() {
        texts.push(match &tool.raw_output {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        });
    }
    let text = texts.join("\n");
    // A file the agent read goes to the file widget too.
    let read_path = ["path", "file_path", "filePath"]
        .iter()
        .find_map(|key| tool.raw_input[*key].as_str());
    if let (Some(ToolCallKind::Read), Some(given), false) = (tool.kind, read_path, text.is_empty())
    {
        let (resolved, _) = tools::resolve(project, given);
        let shown = resolved
            .strip_prefix(project)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| given.to_string());
        let size = std::fs::metadata(&resolved)
            .map(|m| m.len())
            .unwrap_or(text.len() as u64);
        return tools::file_view(
            &shown,
            FileAction::Read,
            size,
            Some(&text),
            None,
            text.clone(),
        );
    }
    ToolResult::Text { text }
}

/// Selectors from `configOptions`, or from the older `modes` and `models` fields.
fn parse_options(result: &Value, legacy: &mut HashMap<String, &'static str>) -> Vec<AgentOption> {
    let value = |v: &Value| {
        Some(AgentOptionValue {
            value: v["value"].as_str()?.to_string(),
            name: v["name"].as_str().unwrap_or_default().to_string(),
            description: v["description"].as_str().map(str::to_string),
        })
    };
    let mut options: Vec<AgentOption> = result["configOptions"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|o| o["type"] == "select")
                .filter_map(|o| {
                    let values = o["options"]
                        .as_array()?
                        .iter()
                        .flat_map(|item| match item["options"].as_array() {
                            Some(group) => group.iter().filter_map(value).collect(),
                            None => value(item).into_iter().collect::<Vec<_>>(),
                        })
                        .collect();
                    Some(AgentOption {
                        id: o["id"].as_str()?.to_string(),
                        name: o["name"].as_str().unwrap_or_default().to_string(),
                        description: o["description"].as_str().map(str::to_string),
                        category: o["category"].as_str().map(str::to_string),
                        current: o["currentValue"].as_str()?.to_string(),
                        values,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let has = |options: &[AgentOption], category: &str| {
        options
            .iter()
            .any(|o| o.category.as_deref() == Some(category))
    };
    let modes = &result["modes"];
    if !has(&options, "mode") {
        if let (Some(current), Some(list)) = (
            modes["currentModeId"].as_str(),
            modes["availableModes"].as_array(),
        ) {
            legacy.insert("mode".into(), "session/set_mode");
            options.push(legacy_option("mode", "Mode", current, list, "id"));
        }
    }
    let models = &result["models"];
    if !has(&options, "model") {
        if let (Some(current), Some(list)) = (
            models["currentModelId"].as_str(),
            models["availableModels"].as_array(),
        ) {
            legacy.insert("model".into(), "session/set_model");
            options.push(legacy_option("model", "Model", current, list, "modelId"));
        }
    }
    options
}

fn legacy_option(id: &str, name: &str, current: &str, list: &[Value], key: &str) -> AgentOption {
    AgentOption {
        id: id.into(),
        name: name.into(),
        description: None,
        category: Some(id.into()),
        current: current.into(),
        values: list
            .iter()
            .filter_map(|v| {
                let value = v[key].as_str()?.to_string();
                Some(AgentOptionValue {
                    name: v["name"].as_str().unwrap_or(&value).to_string(),
                    description: v["description"].as_str().map(str::to_string),
                    value,
                })
            })
            .collect(),
    }
}

/// The value of an agent's mode option closest to a Henia permission mode, by the names
/// agents use (Claude Code: default, acceptEdits, plan, bypassPermissions; Codex:
/// read-only, auto, full-access).
pub(crate) fn agent_mode(option: &AgentOption, mode: PermissionMode) -> Option<String> {
    let wanted: &[&str] = match mode {
        PermissionMode::Ask => &["default", "ask", "read-only", "read_only"],
        PermissionMode::Auto => &["auto", "default"],
        // Never a mode that allows more than Henia's.
        PermissionMode::AcceptEdits => &["acceptEdits", "accept_edits", "accept-edits"],
        PermissionMode::Plan => &["plan", "read-only", "read_only"],
        PermissionMode::FullAccess => &["bypassPermissions", "full-access", "full_access", "yolo"],
    };
    let find = |names: &[&str]| {
        names.iter().find_map(|w| {
            option
                .values
                .iter()
                .find(|v| v.value.eq_ignore_ascii_case(w))
                .map(|v| v.value.clone())
        })
    };
    // Codex offers it only when Henia isolates it as a whole. Its other modes put an
    // isolation of their own in between, which cannot start there. It asks Henia, whose
    // mode answers.
    if let Some(isolated) = find(&["external-sandbox"]) {
        return Some(isolated);
    }
    // No match: the narrowest mode, so a wider one picked before does not stay.
    find(wanted).or_else(|| {
        (mode != PermissionMode::FullAccess)
            .then(|| find(&["default", "ask", "read-only", "read_only", "plan"]))
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    async fn permission_probe(
        mode: PermissionMode,
        call: impl FnOnce(&Path, &Path) -> Value,
    ) -> (Value, Option<PermissionRequest>, Value) {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let henia_protocol::ResponseData::Session { session: snapshot } = app
            .handle(henia_protocol::Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                project_path: project.path().display().to_string(),
                agent_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        let session = app.shared().session(&snapshot.info.id).unwrap();
        session.set_permission_mode(mode).unwrap();
        let mut events = app.subscribe();
        let call = call(project.path(), outside.path());
        let params = json!({
            "toolCall": call,
            "options":[{"optionId":"allow", "kind":"allow_once"}, {"optionId":"deny", "kind":"reject_once"}]
        });
        let observed = tokio::time::timeout(Duration::from_secs(3), async {
            let never = CancellationToken::new();
            let permission = session.agent_permission(&params, &never);
            tokio::pin!(permission);
            loop {
                tokio::select! {
                    outcome = &mut permission => return Ok::<_, String>((None, outcome)),
                    event = events.recv() => {
                        let (id, event) = event.map_err(|e| e.to_string())?;
                        if id == session.id {
                            if let Event::PermissionRequested { request } = event {
                                session.resolve_permission(&request.request_id, PermissionDecision::Deny)?;
                                let outcome = permission.await;
                                return Ok((Some(request), outcome));
                            }
                        }
                    }
                }
            }
        })
        .await;
        app.close().await;
        let (asked, outcome) = observed.expect("bounded permission decision").unwrap();
        let reopened = crate::store::Store::open(&data.path().join("henia.db")).unwrap();
        let stored = reopened.load_events(&session.id).unwrap();
        let recovered = stored.iter().find_map(|entry| match &entry.event {
            Event::PermissionRequested { request } => Some(request),
            _ => None,
        });
        assert_eq!(
            recovered.map(|request| serde_json::to_value(request).unwrap()),
            asked
                .as_ref()
                .map(|request| serde_json::to_value(request).unwrap()),
            "Permission paths and completeness must survive database reopening"
        );
        (call, asked, outcome)
    }

    #[tokio::test]
    async fn two_questions_at_once_are_both_asked_and_answered() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: data.path().into(),
            portable: true,
        })
        .unwrap();
        let henia_protocol::ResponseData::Session { session: snapshot } = app
            .handle(henia_protocol::Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                project_path: project.path().display().to_string(),
                agent_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        let session = app.shared().session(&snapshot.info.id).unwrap();
        session.set_permission_mode(PermissionMode::Ask).unwrap();
        let mut events = app.subscribe();
        let params = |id: &str, command: &str| {
            json!({
                "toolCall": {"toolCallId": id, "title": command, "kind": "execute",
                    "rawInput": {"command": command}},
                "options":[{"optionId":"allow", "kind":"allow_once"}, {"optionId":"deny", "kind":"reject_once"}]
            })
        };
        let (one, two) = (params("call-1", "make one"), params("call-2", "make two"));
        let never = CancellationToken::new();
        let stop = CancellationToken::new();
        let answers = tokio::time::timeout(Duration::from_secs(10), async {
            let both = async {
                tokio::join!(
                    session.agent_permission(&one, &never),
                    session.agent_permission(&two, &never),
                    // Henia's own question shares the slot.
                    session.ask_once(PermissionKind::Tool, "henia", "call-3".into(), "make three", &stop)
                )
            };
            tokio::pin!(both);
            loop {
                tokio::select! {
                    outcomes = &mut both => return outcomes,
                    event = events.recv() => {
                        if let Ok((id, Event::PermissionRequested { request })) = event {
                            if id == session.id {
                                let _ = session.resolve_permission(&request.request_id, PermissionDecision::Deny);
                            }
                        }
                    }
                }
            }
        })
        .await
        .expect("both questions end");
        app.close().await;
        let chosen = |v: &Value| v["outcome"]["optionId"].as_str().map(str::to_string);
        assert_eq!(
            (chosen(&answers.0), chosen(&answers.1), answers.2.clone()),
            (Some("deny".into()), Some("deny".into()), Ok(false)),
            "{answers:?}"
        );
    }

    #[tokio::test]
    async fn accept_edits_does_not_auto_allow_a_mixed_path_call() {
        let (call, asked, outcome) = permission_probe(PermissionMode::AcceptEdits, |project, outside| {
            json!({"toolCallId":"mixed-edit", "title":"Mixed native edit", "kind":"edit",
                "locations":[{"path":project.join("notes.txt")}, {"path":outside.join("other.txt")}]})
        }).await;
        assert!(asked.is_some(), "A mixed-path edit must ask, got {outcome}");
        let asked = asked.unwrap();
        assert!(!asked.can_always);
        assert_eq!(outcome["outcome"]["optionId"], "deny");
        assert_eq!(
            serde_json::to_value(asked).unwrap()["paths"],
            json!([call["locations"][0]["path"], call["locations"][1]["path"]]),
            "The approval request must expose every known file path"
        );
    }

    #[tokio::test]
    async fn malformed_read_locations_do_not_auto_allow_the_known_path() {
        let (_, asked, outcome) = permission_probe(PermissionMode::Ask, |project, _| {
            json!({"toolCallId":"malformed-read", "title":"Read native files", "kind":"read",
                "locations":[{"path":project.join("notes.txt")}, {"path":null}]})
        })
        .await;
        assert!(
            asked.is_some(),
            "Incomplete read locations must ask, got {outcome}"
        );
        assert_eq!(outcome["outcome"]["optionId"], "deny");
    }

    #[tokio::test]
    async fn file_permissions_validate_every_declaration_before_automatic_approval() {
        let cases = [
            ("all-inside", true, false),
            ("inside-first", false, false),
            ("outside-first", false, false),
            ("raw-path-conflict", false, false),
            ("raw-file-conflict", false, false),
            ("fallback-path", true, false),
            ("fallback-file", true, false),
            ("missing", false, true),
            ("null-locations", false, true),
            ("object-locations", false, true),
            ("missing-entry-path", false, true),
            ("null-entry", false, true),
            ("numeric-path", false, true),
            ("blank-path", false, true),
            ("invalid-raw-path", false, true),
            ("raw-conflict", false, false),
            ("duplicate", true, false),
            ("empty-with-fallback", true, false),
        ];
        for (mode, kind) in [
            (PermissionMode::AcceptEdits, "edit"),
            (PermissionMode::Auto, "edit"),
            (PermissionMode::Ask, "read"),
        ] {
            for (shape, allowed, incomplete) in cases {
                let (_, asked, outcome) = permission_probe(mode, |project, outside| {
                    let a = json!({"path":project.join("notes.txt")});
                    let b = json!({"path":project.join("second.txt")});
                    let x = json!({"path":outside.join("other.txt")});
                    let mut call =
                        json!({"toolCallId":"files", "title":"Native file action", "kind":kind});
                    match shape {
                        "all-inside" => call["locations"] = json!([a, b]),
                        "inside-first" => call["locations"] = json!([a, x]),
                        "outside-first" => call["locations"] = json!([x, a]),
                        "raw-path-conflict" => {
                            call["locations"] = json!([a]);
                            call["rawInput"] = json!({"path": x["path"]});
                        }
                        "raw-file-conflict" => {
                            call["locations"] = json!([a]);
                            call["rawInput"] = json!({"file_path": x["path"]});
                        }
                        "fallback-path" => call["rawInput"] = json!({"path": a["path"]}),
                        "fallback-file" => call["rawInput"] = json!({"file_path": a["path"]}),
                        "missing" => {}
                        "null-locations" => {
                            call["locations"] = Value::Null;
                            call["rawInput"] = json!({"path": a["path"]});
                        }
                        "object-locations" => {
                            call["locations"] = json!({"path": a["path"]});
                            call["rawInput"] = json!({"path": a["path"]});
                        }
                        "missing-entry-path" => call["locations"] = json!([a, {}]),
                        "null-entry" => call["locations"] = json!([a, null]),
                        "numeric-path" => call["locations"] = json!([a, {"path":17}]),
                        "blank-path" => call["locations"] = json!([a, {"path":"  "}]),
                        "invalid-raw-path" => {
                            call["locations"] = json!([a]);
                            call["rawInput"] = json!({"path":17});
                        }
                        "raw-conflict" => {
                            call["rawInput"] = json!({"path":a["path"], "file_path":x["path"]})
                        }
                        "duplicate" => {
                            call["locations"] = json!([a, a]);
                            call["rawInput"] = json!({"path": a["path"]});
                        }
                        "empty-with-fallback" => {
                            call["locations"] = json!([]);
                            call["rawInput"] = json!({"path": a["path"]});
                        }
                        _ => unreachable!(),
                    }
                    call
                })
                .await;
                if allowed {
                    assert!(asked.is_none(), "{mode:?}/{kind}/{shape}");
                    assert_eq!(
                        outcome["outcome"]["optionId"], "allow",
                        "{mode:?}/{kind}/{shape}"
                    );
                } else {
                    let request =
                        asked.unwrap_or_else(|| panic!("{mode:?}/{kind}/{shape}: {outcome}"));
                    assert!(!request.can_always, "{mode:?}/{kind}/{shape}");
                    assert_eq!(
                        request.paths_incomplete, incomplete,
                        "{mode:?}/{kind}/{shape}"
                    );
                    assert_eq!(
                        outcome["outcome"]["optionId"], "deny",
                        "{mode:?}/{kind}/{shape}"
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn asked_file_paths_preserve_order_and_deduplicate_and_full_access_stays_explicit() {
        let (call, asked, outcome) = permission_probe(PermissionMode::Ask, |project, _| {
            let first = project.join("first.txt");
            let second = project.join("second.txt");
            json!({"toolCallId":"ordered-edit", "title":"Native edit", "kind":"edit",
                "locations":[{"path":second},{"path":first},{"path":second}],
                "rawInput":{"path":first,"file_path":second}})
        })
        .await;
        let asked = asked.unwrap();
        assert_eq!(
            serde_json::to_value(&asked.paths).unwrap(),
            json!([call["locations"][0]["path"], call["locations"][1]["path"]])
        );
        assert!(!asked.paths_incomplete);
        assert_eq!(outcome["outcome"]["optionId"], "deny");
        for kind in ["edit", "read"] {
            let (_, asked, outcome) = permission_probe(PermissionMode::FullAccess, |project, _| {
                json!({"toolCallId":"explicit-full-access", "title":"Native file action", "kind":kind,
                    "locations":[{"path":project.join("notes.txt")},null]})
            }).await;
            assert!(asked.is_none());
            assert_eq!(outcome["outcome"]["optionId"], "allow");
        }
    }

    async fn lifecycle_session() -> (Arc<Session>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::App::open(&crate::data::DataDir {
            path: dir.path().into(),
            portable: true,
        })
        .unwrap();
        let henia_protocol::ResponseData::Session { session: snapshot } = app
            .handle(henia_protocol::Command::CreateSession {
                group_id: None,
                parent_id: None,
                target: None,
                project_path: dir.path().display().to_string(),
                agent_id: None,
            })
            .await
            .unwrap()
        else {
            panic!("session")
        };
        (app.shared().session(&snapshot.info.id).unwrap(), dir)
    }

    #[tokio::test]
    async fn delivered_input_closes_idle_agent_text_before_the_next_prompt() {
        for native_id in [None, Some("reused-native-id")] {
            let (session, _dir) = lifecycle_session().await;
            lock(&session.data).info.engine.kind = EngineKind::Agent;
            session.set_state(SessionState::Done, None);
            let chunk = |text: &str| {
                let mut update = json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":text}});
                if let Some(id) = native_id {
                    update["messageId"] = json!(id);
                }
                update
            };
            session
                .on_update(&chunk("Waiting for your decision."))
                .unwrap();
            let old_id = session.snapshot().streaming.unwrap().id;
            session
                .add_user_message(None, "Fix the tests.".into())
                .unwrap();
            let delivered = session.snapshot();
            assert!(delivered.streaming.is_none());
            assert_eq!(delivered.messages[0].id, old_id);
            assert_eq!(delivered.messages[0].text, "Waiting for your decision.");
            assert_eq!(delivered.messages[1].role, Role::User);
            lock(&session.data).agent_turn = AgentTurn {
                active: true,
                ..AgentTurn::default()
            };
            session
                .on_update(&chunk("Starting with the tests."))
                .unwrap();
            let live = session.snapshot();
            let new_id = live.streaming.unwrap().id;
            assert_ne!(new_id, old_id);
            session.finish_agent_message().unwrap();
            let snapshot = session.snapshot();
            assert_eq!(
                snapshot
                    .messages
                    .iter()
                    .map(|m| m.text.as_str())
                    .collect::<Vec<_>>(),
                [
                    "Waiting for your decision.",
                    "Fix the tests.",
                    "Starting with the tests."
                ]
            );
            let ids: Vec<_> = snapshot
                .history
                .iter()
                .filter_map(|h| match &h.event {
                    Event::MessageStarted { message_id } => Some(message_id.as_str()),
                    Event::InputDelivered { message, .. } => Some(message.id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(
                ids,
                [
                    old_id.as_str(),
                    snapshot.messages[1].id.as_str(),
                    new_id.as_str()
                ]
            );
            assert!(snapshot
                .history
                .iter()
                .all(|h| !matches!(h.event, Event::TextDelta { .. })));
            let (_, _, stored) = session
                .shared
                .store
                .load_session(&session.id)
                .unwrap()
                .unwrap();
            assert_eq!(
                serde_json::to_value(stored).unwrap(),
                serde_json::to_value(snapshot.messages).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn live_prompt_tools_repair_terminal_state_but_idle_and_replayed_notices_do_not() {
        let (session, _dir) = lifecycle_session().await;
        {
            let mut data = lock(&session.data);
            data.cancel = Some(CancellationToken::new());
            data.agent_turn.active = true;
            data.info.state = SessionState::Done;
        }
        session.on_update(&json!({"sessionUpdate":"tool_call", "toolCallId":"test", "title":"Tests", "status":"in_progress"})).unwrap();
        assert_eq!(session.info().state, SessionState::Running);
        assert_eq!(session.snapshot().info.state, SessionState::Running);
        session
            .on_update(&json!({"sessionUpdate":"config_option_update", "configOptions":[]}))
            .unwrap();
        assert_eq!(session.info().state, SessionState::Running);
        session.close_agent_turn("finished").unwrap();
        lock(&session.data).cancel = None;
        session.set_state(SessionState::Done, None);
        session.on_update(&json!({"sessionUpdate":"agent_message_chunk", "content":{"type":"text","text":"Mode changed"}})).unwrap();
        session
            .on_update(&json!({"sessionUpdate":"config_option_update", "configOptions":[]}))
            .unwrap();
        assert_eq!(session.info().state, SessionState::Done);
        session.finish_agent_message().unwrap();
        {
            let mut data = lock(&session.data);
            data.cancel = Some(CancellationToken::new());
            data.agent_turn.active = true;
            data.agent_turn.replaying = true;
        }
        session
            .on_update(&json!({"sessionUpdate":"tool_call", "toolCallId":"history"}))
            .unwrap();
        assert_eq!(session.info().state, SessionState::Done);
        lock(&session.data).agent_turn.replaying = false;
        lock(&session.data).cancel.as_ref().unwrap().cancel();
        session.on_update(&json!({"sessionUpdate":"tool_call_update", "toolCallId":"test", "status":"completed"})).unwrap();
        assert_eq!(session.info().state, SessionState::Done);
        lock(&session.data).cancel = None;
    }

    #[tokio::test]
    async fn accepting_input_publishes_running_before_the_worker_is_polled() {
        let (session, _dir) = lifecycle_session().await;
        lock(&session.data).info.engine.kind = EngineKind::Agent;
        session.set_state(SessionState::Done, None);
        session
            .send_message("test".into(), henia_protocol::Delivery::Queue)
            .unwrap();
        assert!(session.is_busy());
        assert_eq!(session.snapshot().info.state, SessionState::Running);
        session.stop();
        tokio::time::timeout(Duration::from_secs(5), async {
            while session.is_busy() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[test]
    fn media_ignores_command_source_and_a_transformed_attachment_read() {
        use base64::Engine;
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        fs::write(
            project.path().join("source-only.mp4"),
            b"\0\0\0\x18ftypmp42\0\0\0\0mp42isom",
        )
        .unwrap();
        let mut tool = ToolState {
            title: "Execute".into(),
            kind: Some(ToolCallKind::Execute),
            raw_input: json!({"command":"print('source-only.mp4')"}),
            content: vec![json!({"type":"content","content":{"type":"text","text":"done"}})],
            raw_output: Value::Null,
            ran: None,
            finished: true,
            bridge: None,
            shown: false,
            watch: None,
            told: None,
        };
        assert!(!matches!(
            tool_result(project.path(), data.path(), "s", &tool, None),
            ToolResult::Videos { .. }
        ));
        let png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x03";
        let path = crate::attachments::save(
            data.path(),
            "s",
            "input.png",
            &base64::engine::general_purpose::STANDARD.encode(png),
        )
        .unwrap();
        let mut resized = png.to_vec();
        resized[23] = 4;
        tool.title = "view_image".into();
        tool.kind = Some(ToolCallKind::Read);
        tool.raw_input = json!({"path":path});
        tool.content = vec![
            json!({"type":"content","content":{"type":"image","mimeType":"image/png","data":base64::engine::general_purpose::STANDARD.encode(resized)}}),
        ];
        assert!(!matches!(
            tool_result(project.path(), data.path(), "s", &tool, None),
            ToolResult::Images { .. }
        ));
        tool.kind = Some(ToolCallKind::Other);
        tool.title = "Generate new image".into();
        assert!(
            matches!(tool_result(project.path(), data.path(), "s", &tool, None), ToolResult::Images { images,.. } if images.len() == 1)
        );
    }

    #[test]
    fn henia_modes_map_to_no_wider_agent_mode() {
        let option = |values: &[&str]| AgentOption {
            id: "mode".into(),
            name: "Mode".into(),
            description: None,
            category: Some("mode".into()),
            current: values[0].into(),
            values: values
                .iter()
                .map(|v| AgentOptionValue {
                    value: (*v).into(),
                    name: (*v).into(),
                    description: None,
                })
                .collect(),
        };
        let codex = option(&["read-only", "auto", "full-access"]);
        assert_eq!(
            agent_mode(&codex, PermissionMode::Ask).as_deref(),
            Some("read-only")
        );
        assert_eq!(
            agent_mode(&codex, PermissionMode::FullAccess).as_deref(),
            Some("full-access")
        );
        // Codex has no mode that only accepts edits: the narrowest one, never full access.
        assert_eq!(
            agent_mode(&codex, PermissionMode::AcceptEdits).as_deref(),
            Some("read-only")
        );
        let isolated = option(&["read-only", "agent-full-access", "external-sandbox"]);
        for mode in [PermissionMode::Ask, PermissionMode::FullAccess] {
            assert_eq!(
                agent_mode(&isolated, mode).as_deref(),
                Some("external-sandbox")
            );
        }
        let claude = option(&["default", "acceptEdits", "plan", "bypassPermissions"]);
        assert_eq!(
            agent_mode(&claude, PermissionMode::AcceptEdits).as_deref(),
            Some("acceptEdits")
        );
        assert_eq!(
            agent_mode(&claude, PermissionMode::Plan).as_deref(),
            Some("plan")
        );
    }

    use super::*;

    #[test]
    fn options_from_config_and_legacy_fields() {
        let mut legacy = HashMap::new();
        let result = json!({ "configOptions": [
            { "id": "model", "name": "Model", "category": "model", "type": "select", "currentValue": "b",
              "options": [{ "group": "g", "name": "G", "options": [{ "value": "a", "name": "A" }, { "value": "b", "name": "B" }] }] },
            { "id": "brave", "name": "Brave", "type": "boolean", "currentValue": true }
        ], "modes": { "currentModeId": "ask", "availableModes": [{ "id": "ask", "name": "Ask" }] } });
        let options = parse_options(&result, &mut legacy);
        assert_eq!(
            options.len(),
            2,
            "boolean options are skipped, legacy modes fill the gap"
        );
        assert_eq!(options[0].values.len(), 2);
        assert_eq!(
            (options[1].id.as_str(), options[1].current.as_str()),
            ("mode", "ask")
        );
        assert_eq!(legacy.get("mode"), Some(&"session/set_mode"));

        let mut legacy = HashMap::new();
        let old = json!({ "models": { "currentModelId": "x", "availableModels": [{ "modelId": "x", "name": "X" }] } });
        let options = parse_options(&old, &mut legacy);
        assert_eq!(options[0].values[0].value, "x");
        assert_eq!(legacy.get("model"), Some(&"session/set_model"));
    }
}

/// An agent error that says the agent cannot work now, not that the task went wrong: it
/// needs a sign-in, or its service is down or overloaded. A refusal or a bad prompt is not.
pub(crate) fn unavailable_error(code: i64, message: &str) -> bool {
    let lower = message.to_lowercase();
    code == -32000
        || [
            "auth",
            "sign in",
            "log in",
            "login",
            "unauthorized",
            "forbidden",
            "credentials",
            "token expired",
            "overloaded",
            "service unavailable",
            "internal server error",
            "bad gateway",
            "gateway timeout",
            "connection refused",
            "econnrefused",
            "network error",
        ]
        .iter()
        .any(|w| lower.contains(w))
}

#[cfg(test)]
mod unavailable_tests {
    use super::unavailable_error;

    #[test]
    fn only_engine_trouble_moves_a_task_on() {
        assert!(unavailable_error(-32000, "Authentication required"));
        assert!(unavailable_error(
            -32603,
            "Please log in again: token expired"
        ));
        assert!(unavailable_error(-32603, "529 Overloaded"));
        assert!(unavailable_error(-32603, "503 Service Unavailable"));
        assert!(!unavailable_error(-32603, "The model refused the request"));
        assert!(!unavailable_error(
            -32602,
            "Invalid params: prompt too long"
        ));
        assert!(!unavailable_error(-32603, "Tool failed: file not found"));
    }
}
