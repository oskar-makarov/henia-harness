//! The core as a library: owns the storage and the sessions and executes protocol commands.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use henia_protocol::{
    AgentLimitStatus, AgentLimits, AgentType, Command, CustomAgent, Delivery, EngineInfo,
    EngineKind, Event, LimitSettings, Limits, McpServer, McpTransport, ModelCatalog, ModelInfo,
    PermissionMode, PromptControl, ProviderInfo, ProviderInput, ProviderKind, ProviderLimits,
    ProviderRole, ResponseData, RunTarget, SessionInfo, SessionKind, SessionState, UsageRecord,
    UsageSummary,
};
use henia_provider::{Provider, VENICE_BASE_URL};
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::agent::Session;
use crate::agents::{self, Agents, SearchPath};
use crate::clock::Clock;
use crate::data::{DataDir, Secrets};
use crate::delegate::{self, narrower};
use crate::store::{ProviderRecord, Store};
use crate::tools::Registry;
use crate::{catalog, inventory, mcp, oauth, schedule, skills, telemetry, usage};
use crate::{lock, new_id, now_ms, prompt};

pub(crate) const BASE_PROMPT: &str = "base_prompt";
const DEFAULT_PROVIDER: &str = "default_provider";
const DEFAULT_MODEL: &str = "default_model";
const DEFAULT_MODEL_INFO: &str = "default_model_info";
const CUSTOM_AGENTS: &str = "custom_agents";
const AGENT_REGISTRY: &str = "agent_registry";
/// The version of each installed agent whose models every session already has.
const AGENT_MODELS_SHARED: &str = "agent_models_shared";
const LIMIT_SETTINGS: &str = "limit_settings";

pub fn limit_settings(store: &Store) -> LimitSettings {
    store
        .json_setting(LIMIT_SETTINGS)
        .ok()
        .flatten()
        .unwrap_or(LimitSettings {
            auto_continue: true,
            max_wait_minutes: 24 * 60,
            max_attempts: henia_protocol::DEFAULT_LIMIT_ATTEMPTS,
        })
}

/// What a new session is made from.
pub(crate) struct NewSession {
    pub project_path: String,
    /// A top-level session on an external agent.
    pub agent_id: Option<String>,
    /// `None`: Henia's defaults for a top-level session, the subsession or subagent default
    /// for a child.
    pub target: Option<RunTarget>,
    pub parent: Option<Arc<Session>>,
    pub kind: SessionKind,
    pub parent_call_id: Option<String>,
    pub agent_type: Option<AgentType>,
    /// The isolated copy it works in; `project_path` is then the copy.
    pub workspace_id: Option<String>,
    /// The project group of a top-level session. A child takes its parent's.
    pub group_id: Option<String>,
}

/// A stage of opening the core, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Starting {
    /// The data folder and the database.
    Database,
    /// Settings, providers and the sessions as they were left.
    Sessions,
    /// Usage data, agents, connectors and schedules.
    Services,
}

/// What sessions share.
pub(crate) struct Shared {
    pub diagnostics: crate::diagnostics::Diagnostics,
    pub support_diagnostics: Arc<Mutex<crate::support_diagnostics::Cache>>,
    pub office_updates: Arc<crate::office_update::Updates>,
    pub store: Store,
    pub tools: Registry,
    pub events: broadcast::Sender<(String, Event)>,
    pub agents: Agents,
    pub secrets: Secrets,
    /// The data folder.
    pub data_dir: PathBuf,
    /// Everything stays in the data folder, keys included.
    pub portable: bool,
    pub mcp: crate::mcp::Mcp,
    /// Sessions loaded into memory.
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Files a subagent changed, held for it until it finishes.
    pub claims: Mutex<HashMap<PathBuf, String>>,
    /// The time waits and schedules run on.
    pub clock: Arc<Clock>,
    /// Engines (`provider:<id>`, `agent:<id>`) known to be limited, and until when.
    pub engine_waits: Mutex<HashMap<String, u64>>,
    /// Woken when schedules change or a turn ends.
    pub schedules_changed: tokio::sync::Notify,
    pub schedules_lock: Mutex<()>,
    /// Watches GitHub and the local webhook for the tasks that events start.
    pub events_watch: Arc<crate::events::Events>,
    /// Henia on the user's own servers, over ssh.
    pub servers: crate::ssh_space::Servers,
    pub push: crate::push::Push,
    /// Tasks whose run is being started, so a wake in between does not start it twice.
    pub firing: Mutex<std::collections::HashSet<String>>,
    /// Access from phones over the local network.
    pub network: crate::network::Network,
    /// Access from paired phones anywhere, through a relay.
    pub remote: crate::remote::Remote,
    /// The embedded browser, one for all sessions.
    pub browser: crate::browser::Browser,
    pub spaces: crate::spaces::Spaces,
    /// The app the agent looks at, one for all sessions.
    pub eyes: crate::app_eyes::Eyes,
    /// Usage data, only with the user's consent.
    pub telemetry: crate::telemetry::Telemetry,
    /// Long-term memory's sign-in.
    pub memory: crate::memory::Memory,
    /// How many subagents run at once, per engine.
    pub pool: Arc<crate::pool::Pool>,
    /// Agents' own sign-ins run in the background.
    pub sign_ins: crate::agent_signin::SignIns,
    /// The secrets' scrubber; their names and values are in `store` and `secrets`.
    pub vault: crate::vault::Vault,
    /// Henia's own tools for external agents, over MCP.
    pub bridge: crate::bridge::Bridge,
    external_import: tokio::sync::Mutex<()>,
}

fn model_values(info: &SessionInfo) -> Option<&[henia_protocol::AgentOptionValue]> {
    info.engine
        .options
        .iter()
        .find(|o| o.category.as_deref() == Some("model"))
        .map(|o| o.values.as_slice())
}

fn set_model_values(info: &mut SessionInfo, values: &[henia_protocol::AgentOptionValue]) {
    for option in &mut info.engine.options {
        if option.category.as_deref() == Some("model") {
            option.values = values.to_vec();
        }
    }
}

impl Shared {
    fn monitor_resources(self: &Arc<Self>) {
        let weak = Arc::downgrade(self);
        self.pool.start_monitor(move |tick| {
            let weak = weak.clone();
            async move {
                let Some(shared) = weak.upgrade() else { return };
                let sessions: Vec<_> = lock(&shared.sessions).values().cloned().collect();
                if sessions.is_empty() {
                    return;
                }
                // Rotate a bounded batch. Protected servers must not starve later idle sessions.
                for session in sessions
                    .iter()
                    .cycle()
                    .skip((tick as usize * 4) % sessions.len())
                    .take(sessions.len().min(4))
                {
                    session.reclaim_idle_agent().await;
                }
            }
        });
    }
    /// The kind of provider for usage data: a preset at its own address, else `custom`.
    pub(crate) fn telemetry_provider(&self, provider_id: Option<&str>) -> telemetry::Provider {
        use telemetry::Provider as P;
        let Some(record) = provider_id.and_then(|id| self.record(id).ok()) else {
            return P::None;
        };
        let at_preset = catalog::presets().iter().any(|p| {
            p.kind == record.kind
                && !p.base_url.is_empty()
                && p.base_url.trim_end_matches('/') == record.base_url.trim_end_matches('/')
        });
        match record.kind {
            _ if !at_preset => P::Custom,
            ProviderKind::Venice => P::Venice,
            ProviderKind::Openrouter => P::Openrouter,
            ProviderKind::Openai => P::Openai,
            ProviderKind::Anthropic => P::Anthropic,
            ProviderKind::OpenaiCompatible => P::Custom,
        }
    }

    /// Engine, agent, provider and model of a session, as usage data names them. An
    /// external agent's model is always `custom`: its values come from the agent, and
    /// there is no public catalog to check them against.
    pub(crate) fn telemetry_engine(
        &self,
        info: &SessionInfo,
    ) -> (
        telemetry::Engine,
        telemetry::Agent,
        telemetry::Provider,
        telemetry::Model,
    ) {
        use telemetry::{Agent, Engine, Model, Provider};
        match (&info.engine.kind, &info.engine.agent_id) {
            (EngineKind::Agent, Some(agent_id)) => {
                let custom = self
                    .custom_agents()
                    .unwrap_or_default()
                    .iter()
                    .any(|a| &a.id == agent_id);
                (
                    Engine::Acp,
                    Agent::of(agent_id, custom),
                    Provider::None,
                    Model::custom(),
                )
            }
            _ => {
                let provider = self.telemetry_provider(info.provider_id.as_deref());
                let model = match (&info.provider_id, &info.model) {
                    (Some(provider_id), Some(model)) => Model::of(
                        provider,
                        model,
                        self.stored_model_info(provider_id, model).is_some(),
                    ),
                    _ => Model::custom(),
                };
                (Engine::Native, Agent::None, provider, model)
            }
        }
    }

    /// The daily summary of how Henia is set up: counts and switches only.
    pub(crate) fn settings_daily(&self) -> telemetry::Event {
        let context = self.telemetry.context();
        let theme = context.theme.as_deref().and_then(|t| match t {
            "dark" => Some(telemetry::Theme::Dark),
            "light" => Some(telemetry::Theme::Light),
            "system" => Some(telemetry::Theme::System),
            _ => None,
        });
        let providers = self
            .store
            .providers()
            .unwrap_or_default()
            .iter()
            .filter(|r| self.api_key(r).is_some() || r.kind == ProviderKind::OpenaiCompatible)
            .count();
        let custom = self.custom_agents().unwrap_or_default();
        let mcp_servers = mcp::configs(&self.store)
            .iter()
            .filter(|c| c.id != crate::memory::SERVER_ID)
            .filter(|c| self.mcp_info(c).status == henia_protocol::McpStatus::Connected)
            .count();
        let skills = skills::list_local(&self.data_dir, None, &self.store)
            .iter()
            .filter(|s| s.enabled)
            .count();
        telemetry::Event::SettingsDaily {
            theme,
            default_mode: PermissionMode::Ask,
            close_to_tray: context.close_to_tray,
            auto_update: context.auto_update,
            providers: providers as u64,
            agents: self.agents.startable(&custom).len() as u64,
            mcp_servers: mcp_servers as u64,
            skills: skills as u64,
            memory: crate::memory::connected(self),
            remote_access: crate::network::settings(&self.store).enabled,
        }
    }

    /// Brings the agents Henia installed up to date, reading the registry again so agents from
    /// it follow, and their models to every session. Returns what failed to update and whether
    /// everything is done.
    pub(crate) async fn update_agents(self: &Arc<Self>) -> (Vec<String>, bool) {
        let url = std::env::var("HENIA_ACP_REGISTRY_URL")
            .unwrap_or_else(|_| agents::REGISTRY_URL.to_string());
        if let Ok(body) = agents::download_registry(&url).await {
            let _ = self.store.set_setting(
                AGENT_REGISTRY,
                Some(&json!({ "fetched_at": now_ms(), "body": body }).to_string()),
            );
        }
        let cached = self.registry().ok().flatten();
        let failed = self
            .agents
            .update_installs(cached.as_ref().map(|(body, _)| body))
            .await;
        // Not only what was updated just now: the models of an earlier update may not have
        // reached the sessions, or the version before this one did not hand them on at all.
        let mut known: std::collections::BTreeMap<String, String> = self
            .store
            .json_setting(AGENT_MODELS_SHARED)
            .ok()
            .flatten()
            .unwrap_or_default();
        let mut done = failed.is_empty();
        for (id, version) in self.agents.installed_versions() {
            if known.get(&id) == Some(&version) {
                continue;
            }
            if self.refresh_agent_models(&id).await {
                known.insert(id, version);
                let _ = self.store.set_json_setting(AGENT_MODELS_SHARED, &known);
            } else {
                done = false;
            }
        }
        (failed, done)
    }

    /// Asks an agent for its models through one idle session on it; the answer then reaches
    /// the other sessions (`share_agent_models`). Returns whether no session is left waiting.
    async fn refresh_agent_models(self: &Arc<Self>, agent_id: &str) -> bool {
        let sessions: Vec<SessionInfo> = self
            .store
            .load_sessions()
            .unwrap_or_default()
            .into_iter()
            .filter(|info| {
                info.engine.agent_id.as_deref() == Some(agent_id) && model_values(info).is_some()
            })
            .collect();
        let idle = |info: &&SessionInfo| {
            info.deleted_at.is_none()
                && info.archived_at.is_none()
                && info.parent_id.is_none()
                && matches!(
                    info.state,
                    SessionState::Idle | SessionState::Done | SessionState::Error
                )
        };
        // A session that cannot open leaves it to the next.
        for info in sessions.iter().filter(idle).take(3) {
            let Ok(session) = self.session(&info.id) else {
                continue;
            };
            // A connected agent may be the version before: it would name the old models.
            session.reclaim_idle_agent().await;
            if session.agent_connected() {
                continue;
            }
            let models = tokio::time::timeout(Duration::from_secs(120), session.agent_models());
            if matches!(models.await, Ok(Ok(_))) {
                return true;
            }
        }
        sessions.is_empty()
    }

    /// Gives the models an agent just named to every other session on it. A session keeps
    /// the list it last got and would otherwise ask again only with its next message.
    pub(crate) fn share_agent_models(&self, from: &SessionInfo) {
        let (Some(agent_id), Some(values)) = (&from.engine.agent_id, model_values(from)) else {
            return;
        };
        for mut info in self.store.load_sessions().unwrap_or_default() {
            if info.id == from.id
                || info.engine.agent_id.as_ref() != Some(agent_id)
                || model_values(&info).is_none_or(|known| known == values)
            {
                continue;
            }
            if let Some(session) = self.loaded_session(&info.id) {
                session.mark(|info| set_model_values(info, values));
            } else if let Ok(Some((_, plan, _))) = self.store.load_session(&info.id) {
                set_model_values(&mut info, values);
                let _ = self.store.save_session(&info, &plan);
                let _ = self
                    .events
                    .send((info.id.clone(), Event::SessionUpdated { session: info }));
            }
        }
    }

    /// Makes today's summary once a day and sends what waits.
    pub(crate) async fn telemetry_tick(&self) {
        if !self.telemetry.is_on() {
            return;
        }
        let today = chrono::Local::now().format("%Y-%m-%d").to_string();
        if self.telemetry.daily_due(&today) {
            self.telemetry.record(self.settings_daily());
        }
        self.telemetry.flush().await;
        crate::support::send_past(self).await;
    }

    /// Tells every client how the browser stands, and answers with it.
    async fn browser_changed(&self) -> Result<ResponseData, String> {
        let browser = self.browser.status(&self.data_dir).await;
        let _ = self.events.send((
            String::new(),
            Event::BrowserUpdated {
                browser: browser.clone(),
            },
        ));
        Ok(ResponseData::Browser { browser })
    }

    /// The rule files of a project, as a session there would use them.
    pub fn project_rules(&self, project: &str) -> Result<Vec<crate::rules::Rule>, String> {
        let home = inventory::Roots::system().map(|r| r.home);
        let off = crate::rules::disabled(&self.store, project);
        Ok(crate::rules::discover(
            Path::new(project),
            home.as_deref(),
            &self.base_prompt()?,
            &off,
        ))
    }

    pub fn base_prompt(&self) -> Result<String, String> {
        Ok(self
            .store
            .setting(BASE_PROMPT)?
            .unwrap_or_else(|| prompt::DEFAULT_BASE_PROMPT.to_string()))
    }

    /// The stored key, or `VENICE_API_KEY` from the environment for Venice.
    fn api_key(&self, record: &ProviderRecord) -> Option<String> {
        let stored = self.secrets.get(&record.id).filter(|key| !key.is_empty());
        let from_env = || match record.kind {
            ProviderKind::Venice => std::env::var("VENICE_API_KEY")
                .ok()
                .filter(|key| !key.is_empty()),
            _ => None,
        };
        stored.or_else(from_env)
    }

    pub fn custom_agents(&self) -> Result<Vec<CustomAgent>, String> {
        Ok(self.store.json_setting(CUSTOM_AGENTS)?.unwrap_or_default())
    }

    /// The cached registry and when it was downloaded.
    fn registry(&self) -> Result<Option<(Value, u64)>, String> {
        let cached: Option<Value> = self.store.json_setting(AGENT_REGISTRY)?;
        Ok(cached.and_then(|c| Some((c["body"].clone(), c["fetched_at"].as_u64()?))))
    }

    pub(crate) fn record(&self, provider_id: &str) -> Result<ProviderRecord, String> {
        self.store
            .providers()?
            .into_iter()
            .find(|p| p.id == provider_id)
            .ok_or_else(|| "This provider does not exist any more.".to_string())
    }

    /// A client for the provider, and whether it has an API key.
    pub fn provider(&self, provider_id: &str) -> Result<(Provider, bool), String> {
        let record = self.record(provider_id)?;
        let key = self.api_key(&record);
        let has_key = key.is_some();
        Ok((Provider::new(record.kind, &record.base_url, key), has_key))
    }

    fn provider_info(&self, record: ProviderRecord) -> ProviderInfo {
        ProviderInfo {
            has_api_key: self.api_key(&record).is_some(),
            extra_body: Provider::extra_body(record.kind).map(|extra| extra.to_string()),
            id: record.id,
            name: record.name,
            kind: record.kind,
            base_url: record.base_url,
            role: record.role,
        }
    }

    /// The session from memory, or loaded from storage.
    pub fn session(self: &Arc<Self>, id: &str) -> Result<Arc<Session>, String> {
        let mut sessions = lock(&self.sessions);
        if let Some(session) = sessions.get(id) {
            return Ok(session.clone());
        }
        let (info, plan, messages) = self
            .store
            .load_session(id)?
            .ok_or("This session does not exist.")?;
        let session = Arc::new(Session::new(self.clone(), info, plan, messages));
        sessions.insert(id.to_string(), session.clone());
        Ok(session)
    }

    /// Drops a purged session from memory.
    pub(crate) fn forget_session(&self, id: &str) {
        lock(&self.sessions).remove(id);
    }

    /// The session if it is loaded, without loading it.
    pub(crate) fn loaded_session(&self, id: &str) -> Option<Arc<Session>> {
        lock(&self.sessions).get(id).cloned()
    }

    pub async fn create_session(self: &Arc<Self>, new: NewSession) -> Result<Arc<Session>, String> {
        self.create_session_inner(new, None).await
    }

    async fn create_session_inner(
        self: &Arc<Self>,
        new: NewSession,
        external_id: Option<&str>,
    ) -> Result<Arc<Session>, String> {
        let project = std::path::absolute(PathBuf::from(&new.project_path))
            .map_err(|e| format!("Cannot use {} as a project folder: {e}", new.project_path))?;
        if !project.is_dir() {
            return Err(format!("{} is not a folder.", project.display()));
        }
        let project_path = project.display().to_string();
        let parent = new.parent.as_ref().map(|p| p.info());
        let (settings, _) = delegate::settings(&self.store, Some(&project_path))?;
        let depth = parent.as_ref().map_or(0, |p| p.depth + 1);
        // A review is asked for by the user and starts no children: it fits at any depth.
        let review = new
            .agent_type
            .as_ref()
            .is_some_and(|t| t.name == crate::review::REVIEW_TYPE);
        if depth > settings.max_depth && !review {
            return Err(format!(
                "Children may be nested {} levels deep at most. Do this part yourself.",
                settings.max_depth
            ));
        }
        let default_target = match new.kind {
            SessionKind::Subagent => settings.subagent_target,
            _ => settings.subsession_target,
        };
        // A new top-level session starts on the project's code engine, when it has one.
        let code_role = (parent.is_none() && new.agent_id.is_none() && new.target.is_none())
            .then(|| {
                crate::engines::roles(&self.store, Some(&project_path))
                    .0
                    .code
            })
            .flatten();
        let target = match (new.agent_id, new.target.or(code_role)) {
            (Some(agent_id), _) => Some(RunTarget::Agent {
                agent_id,
                model: None,
            }),
            (None, Some(target)) => Some(target),
            (None, None) => parent.is_some().then_some(default_target),
        };
        let target = match target {
            Some(RunTarget::Inherit) => parent.as_ref().and_then(target_of),
            other => other,
        };

        let store = &self.store;
        let mut engine = EngineInfo::default();
        let mut agent_model = None;
        let (provider_id, model, model_info) = match target {
            None if parent.is_some() => {
                return Err("The parent session has no engine to inherit yet.".into())
            }
            None => (
                store.setting(DEFAULT_PROVIDER)?,
                store.setting(DEFAULT_MODEL)?,
                store
                    .setting(DEFAULT_MODEL_INFO)?
                    .and_then(|json| serde_json::from_str(&json).ok()),
            ),
            Some(RunTarget::Henia { provider_id, model }) => {
                self.record(&provider_id)?;
                let info = self.model_info(&provider_id, &model).await;
                (Some(provider_id), Some(model), info)
            }
            Some(RunTarget::Agent { agent_id, model }) => {
                // Fails early when the agent cannot be started at all.
                let launch = self.agents.launch(&agent_id, &self.custom_agents()?)?;
                engine = EngineInfo {
                    kind: EngineKind::Agent,
                    agent_id: Some(agent_id),
                    agent_name: Some(launch.name),
                    prompt: PromptControl::ManagedByAgent,
                    options: Vec::new(),
                    agent_picks_model: true,
                    memory: None,
                    henia_tools: None,
                };
                agent_model = model;
                (None, None, None)
            }
            Some(RunTarget::Inherit) => unreachable!("resolved above"),
        };
        let read_only = new.agent_type.as_ref().is_some_and(|t| t.read_only);
        let permission_mode = match &parent {
            Some(parent) if read_only => narrower(parent.permission_mode, PermissionMode::Plan),
            // In an isolated copy nothing outside it runs without asking, whatever the parent's
            // mode: Auto at most.
            Some(parent) if new.workspace_id.is_some() => {
                narrower(parent.permission_mode, PermissionMode::Auto)
            }
            Some(parent) => parent.permission_mode,
            None => PermissionMode::Ask,
        };
        let now = now_ms();
        let context_limit = model_info.as_ref().and_then(|m| m.context_length);
        let info = SessionInfo {
            id: new_id(),
            title: "New session".into(),
            project_path,
            state: SessionState::Idle,
            permission_mode,
            provider_id,
            model,
            model_info,
            context_tokens: 0,
            last_error: None,
            created_at: now,
            updated_at: now,
            engine,
            parent_id: parent.as_ref().map(|p| p.id.clone()),
            parent_call_id: new.parent_call_id,
            kind: new.kind,
            depth,
            agent_type: new.agent_type.as_ref().map(|t| t.name.clone()),
            limit_wait: None,
            auto_continue: None,
            workspace_id: new.workspace_id,
            // A child works within its parent's scope and answers in its style.
            scope: parent.as_ref().and_then(|p| p.scope.clone()),
            style: parent.as_ref().and_then(|p| p.style.clone()),
            relay: None,
            // A child is listed under its parent, so it is in the parent's group.
            group_id: match &parent {
                Some(parent) => parent.group_id.clone(),
                None => new.group_id,
            },
            context_limit,
            extra_roots: parent
                .as_ref()
                .map(|p| p.extra_roots.clone())
                .unwrap_or_default(),
            title_by_user: false,
            task_id: None,
            open_questions: 0,
            unseen: None,
            archived_at: None,
            deleted_at: None,
        };
        store.save_session(&info, &[])?;
        if let Some(source) = external_id {
            store.set_setting(&format!("agent_fork:{}", info.id), Some(source))?;
        }
        let session = Arc::new(Session::new(
            self.clone(),
            info.clone(),
            Vec::new(),
            Vec::new(),
        ));
        // A child may use the tools of its type, never more than its parent.
        let parent_tools = new.parent.as_ref().and_then(|p| p.allowed_tools());
        let type_tools = new.agent_type.and_then(|t| t.tools);
        let tools = match (parent_tools, type_tools) {
            (Some(parent), Some(own)) => {
                Some(own.into_iter().filter(|t| parent.contains(t)).collect())
            }
            (parent, own) => parent.or(own),
        };
        session.set_allowed_tools(tools);
        lock(&self.sessions).insert(info.id.clone(), session.clone());
        if let Some(parent) = &new.parent {
            parent.add_child(session.clone());
        }
        let (engine, agent, provider, _) = self.telemetry_engine(&info);
        let kind = match info.kind {
            SessionKind::Main => telemetry::Kind::Session,
            SessionKind::Subsession => telemetry::Kind::Subsession,
            SessionKind::Subagent => telemetry::Kind::Subagent,
        };
        self.telemetry.record(telemetry::Event::SessionNew {
            engine,
            agent,
            provider,
            kind,
        });
        match info.kind {
            SessionKind::Subsession => self.telemetry.record(telemetry::Event::Feature {
                name: telemetry::Feature::Subsession,
            }),
            SessionKind::Subagent => self.telemetry.record(telemetry::Event::Feature {
                name: telemetry::Feature::Subagent,
            }),
            SessionKind::Main => {}
        }
        let _ = self
            .events
            .send((info.id.clone(), Event::SessionUpdated { session: info }));
        if session.is_agent() {
            session.start_agent(agent_model);
        }
        Ok(session)
    }

    /// The stored catalog, empty if the models were never loaded.
    pub fn catalog(&self, provider_id: &str) -> Result<ModelCatalog, String> {
        let stored = self.store.json_setting(&catalog_key(provider_id))?;
        Ok(stored.unwrap_or_else(|| ModelCatalog {
            provider_id: provider_id.to_string(),
            ..Default::default()
        }))
    }

    async fn refresh_models(&self, provider_id: &str) -> Result<ModelCatalog, String> {
        let (provider, _) = self.provider(provider_id)?;
        let loaded = provider.list_models().await.map_err(|e| e.to_string())?;
        let catalog = catalog::merge(&self.catalog(provider_id)?, loaded, now_ms());
        self.store
            .set_json_setting(&catalog_key(provider_id), &catalog)?;
        Ok(catalog)
    }

    /// Enabled models, loading the list from the provider the first time.
    async fn enabled_models(&self, provider_id: &str) -> Result<Vec<ModelInfo>, String> {
        let mut catalog = self.catalog(provider_id)?;
        if catalog.fetched_at.is_none() {
            catalog = self.refresh_models(provider_id).await?;
        }
        Ok(catalog::enabled(&catalog))
    }

    /// The model's entry in the stored list, without asking the provider.
    pub(crate) fn stored_model_info(&self, provider_id: &str, model: &str) -> Option<ModelInfo> {
        self.catalog(provider_id)
            .ok()?
            .models
            .into_iter()
            .map(|m| m.info)
            .find(|m| m.id == model)
    }

    /// Limits and pricing of a model, if the provider reports them. Never fails:
    /// a model can be used without them.
    async fn model_info(&self, provider_id: &str, model: &str) -> Option<ModelInfo> {
        let mut catalog = self.catalog(provider_id).ok()?;
        if catalog.fetched_at.is_none() {
            catalog = self.refresh_models(provider_id).await.ok()?;
        }
        catalog
            .models
            .into_iter()
            .map(|m| m.info)
            .find(|m| m.id == model)
    }

    /// Engines and models a child can be started on, as `RunTarget` texts. Only what is
    /// known without asking anyone: stored model lists and agents that can be started.
    pub fn target_choices(&self) -> Vec<String> {
        let mut choices = vec!["inherit".to_string()];
        for record in self.store.providers().unwrap_or_default() {
            if let Ok(catalog) = self.catalog(&record.id) {
                choices.extend(
                    catalog::enabled(&catalog)
                        .iter()
                        .map(|m| format!("henia:{}:{}", record.id, m.id)),
                );
            }
        }
        let custom = self.custom_agents().unwrap_or_default();
        for id in self.agents.startable(&custom) {
            choices.push(format!("agent:{id}"));
        }
        choices
    }

    /// Stores one request's usage and tells the clients, with the running totals.
    pub fn record_usage(&self, record: UsageRecord) {
        let _ = self.store.add_usage(&record);
        let sessions = self.store.load_sessions().unwrap_or_default();
        let records = self.store.usage().unwrap_or_default();
        let root = usage::root(&sessions, &record.session_id);
        let family = usage::subtree(&sessions, &root);
        let session_total =
            usage::totals(records.iter().filter(|r| r.session_id == record.session_id));
        let root_total = usage::totals(records.iter().filter(|r| family.contains(&r.session_id)));
        let session_id = record.session_id.clone();
        let _ = self.events.send((
            session_id.clone(),
            Event::UsageRecorded {
                record,
                session_total,
                root_session_id: root,
                root_total,
            },
        ));
        self.summary_changed(&session_id);
    }

    fn mcp_info(&self, config: &mcp::McpConfig) -> McpServer {
        self.mcp.info(config, &self.secrets)
    }

    fn mcp_config(&self, id: &str) -> Result<mcp::McpConfig, String> {
        mcp::configs(&self.store)
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| "This MCP server does not exist.".to_string())
    }

    /// Connects a server in the background and tells the clients how it went.
    pub fn connect_mcp(self: &Arc<Self>, config: mcp::McpConfig) {
        let shared = self.clone();
        tokio::spawn(async move {
            shared
                .mcp
                .connect(&config, &shared.store, &shared.secrets, &shared.pool)
                .await;
            // Read again: connecting may have learned that the server uses OAuth.
            let config = shared.mcp_config(&config.id).unwrap_or(config);
            let server = shared.mcp_info(&config);
            if server.status == henia_protocol::McpStatus::Failed {
                let area = if config.id == crate::memory::SERVER_ID {
                    telemetry::Area::Memory
                } else {
                    telemetry::Area::Mcp
                };
                shared.telemetry.record(telemetry::Event::Error {
                    area,
                    code: telemetry::Code::of("connect_failed"),
                });
            }
            // Memory is shown as its own feature, not in the list of servers.
            if config.id == crate::memory::SERVER_ID {
                crate::memory::refresh_usage(&shared).await;
                return;
            }
            let _ = shared
                .events
                .send((String::new(), Event::McpServerUpdated { server }));
        });
    }

    /// The overview a tray menu shows.
    pub fn usage_summary(&self) -> UsageSummary {
        let sessions = self.store.load_sessions().unwrap_or_default();
        let records = self.store.usage().unwrap_or_default();
        let day = |at: u64, format: &str| {
            chrono::DateTime::from_timestamp_millis(at as i64)
                .map(|t| t.with_timezone(&chrono::Local).format(format).to_string())
                .unwrap_or_default()
        };
        let now = now_ms();
        let (today, month) = (day(now, "%Y-%m-%d"), day(now, "%Y-%m"));
        let count = |states: &[SessionState]| {
            sessions
                .iter()
                .filter(|s| states.contains(&s.state))
                .count() as u32
        };
        UsageSummary {
            today: usage::totals(records.iter().filter(|r| day(r.at, "%Y-%m-%d") == today)),
            month: usage::totals(records.iter().filter(|r| day(r.at, "%Y-%m") == month)),
            running_sessions: count(&[SessionState::Running]),
            waiting_for_user: count(&[SessionState::WaitingForUser]),
            waiting_for_limit: count(&[SessionState::WaitingForLimit, SessionState::NeedsBalance]),
        }
    }

    pub fn summary_changed(&self, session_id: &str) {
        let _ = self.events.send((
            session_id.to_string(),
            Event::UsageSummaryUpdated {
                summary: self.usage_summary(),
            },
        ));
    }

    /// Keeps what a provider said about its balance and limits.
    pub fn record_limits(&self, session_id: &str, provider_id: &str, mut limits: ProviderLimits) {
        limits.provider_id = provider_id.to_string();
        limits.updated_at = now_ms();
        crate::meters::note_provider(&self.store, &limits);
        let _ = self
            .store
            .set_json_setting(&format!("limits:{provider_id}"), &limits);
        let _ = self
            .events
            .send((session_id.to_string(), Event::LimitsUpdated { limits }));
    }

    fn limits(&self) -> Result<Limits, String> {
        let mut providers = Vec::new();
        for record in self.store.providers()? {
            if let Some(limits) = self.store.json_setting(&format!("limits:{}", record.id))? {
                providers.push(limits);
            }
        }
        // Agents speak of limits only through ACP, which has no field for plan limits.
        let mut agents: Vec<AgentLimits> = Vec::new();
        for info in self.store.load_sessions()? {
            let (Some(agent_id), EngineKind::Agent) =
                (info.engine.agent_id.clone(), info.engine.kind)
            else {
                continue;
            };
            if agents.iter().any(|a| a.agent_id == agent_id) {
                continue;
            }
            agents.push(AgentLimits {
                name: info.engine.agent_name.clone().unwrap_or_else(|| agent_id.clone()),
                agent_id,
                status: AgentLimitStatus::NotReported,
                context_used: Some(u64::from(info.context_tokens)),
                context_size: None,
                note: "The agent does not report plan limits or remaining quota. Check them in its own CLI.".into(),
            });
        }
        Ok(Limits { providers, agents })
    }

    fn usage_report(
        &self,
        session_id: Option<&str>,
    ) -> Result<henia_protocol::UsageReport, String> {
        let sessions = self.store.load_sessions()?;
        let records = self.store.usage()?;
        let mut names = HashMap::new();
        for record in self.store.providers()? {
            names.insert(format!("provider:{}", record.id), record.name);
        }
        for info in &sessions {
            if let (Some(id), Some(name)) = (&info.engine.agent_id, &info.engine.agent_name) {
                names.insert(format!("agent:{id}"), name.clone());
            }
        }
        Ok(usage::report(&records, &sessions, session_id, &names))
    }
}

/// The engine and model a session runs on, to hand down to a child.
fn target_of(info: &SessionInfo) -> Option<RunTarget> {
    match (&info.engine.kind, &info.engine.agent_id) {
        (EngineKind::Agent, Some(agent_id)) => Some(RunTarget::Agent {
            agent_id: agent_id.clone(),
            model: info.model.clone(),
        }),
        _ => Some(RunTarget::Henia {
            provider_id: info.provider_id.clone()?,
            model: info.model.clone()?,
        }),
    }
}

pub struct App {
    shared: Arc<Shared>,
    diagnostics_owner: Mutex<Option<crate::diagnostics::DiagnosticsOwner>>,
    /// Counted in `OPEN_APPS` until it closes.
    counted: std::sync::atomic::AtomicBool,
}

/// Apps open in this process. The app has one; tests run many side by side.
static OPEN_APPS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl App {
    pub fn open(data: &DataDir) -> Result<Arc<Self>, String> {
        Self::open_with(data, &|_| {})
    }

    /// `open`, telling `progress` each stage as it begins, for a splash screen.
    pub fn open_with(data: &DataDir, progress: &dyn Fn(Starting)) -> Result<Arc<Self>, String> {
        let owner = crate::diagnostics::DiagnosticsOwner::open(&data.path);
        let diagnostics = owner.handle();
        Self::open_inner(data, progress, diagnostics, Some(owner))
    }

    /// The caller owns and shuts down the injected diagnostics worker.
    pub fn open_with_diagnostics(
        data: &DataDir,
        progress: &dyn Fn(Starting),
        diagnostics: crate::diagnostics::Diagnostics,
    ) -> Result<Arc<Self>, String> {
        Self::open_inner(data, progress, diagnostics, None)
    }

    fn open_inner(
        data: &DataDir,
        progress: &dyn Fn(Starting),
        diagnostics: crate::diagnostics::Diagnostics,
        owner: Option<crate::diagnostics::DiagnosticsOwner>,
    ) -> Result<Arc<Self>, String> {
        let report = |stage| {
            let action = match stage {
                Starting::Database => "database",
                Starting::Sessions => "sessions",
                Starting::Services => "services",
            };
            diagnostics.record("startup", action, "begin", None);
            progress(stage);
        };
        report(Starting::Database);
        fs::create_dir_all(&data.path)
            .map_err(|e| format!("Cannot create the data folder {}: {e}", data.path.display()))?;
        let store = Store::open(&data.path.join("henia.db"))?;
        crate::leftovers::note(&data.path);
        crate::workspace::rebase(&store, &data.path)?;
        crate::workspace::load(&store)?;
        crate::attempts::recover(&store)?;
        crate::merge_queue::recover(&store)?;
        if store.providers()?.is_empty() {
            store.save_provider(&ProviderRecord {
                id: "venice".into(),
                name: "Venice".into(),
                kind: ProviderKind::Venice,
                base_url: VENICE_BASE_URL.into(),
                role: ProviderRole::Chat,
            })?;
        }
        // Nothing survives a restart mid-turn: sessions that were busy are idle now. Limit
        // waits are kept and picked up below.
        report(Starting::Sessions);
        store.questions_stop_waiting(None)?;
        let mut waits = Vec::new();
        for mut info in store.load_sessions()? {
            if let (SessionState::WaitingForLimit | SessionState::NeedsBalance, Some(wait)) =
                (info.state, info.limit_wait.clone())
            {
                waits.push((info.id.clone(), wait));
                continue;
            }
            if matches!(
                info.state,
                SessionState::Running | SessionState::WaitingForUser
            ) {
                info.state = SessionState::Idle;
                if let Some((_, plan, _)) = store.load_session(&info.id)? {
                    store.save_session(&info, &plan)?;
                }
            }
        }
        report(Starting::Services);
        let (events, _) = broadcast::channel(4096);
        crate::hardware::set_events(events.clone());
        let telemetry = telemetry::Telemetry::open(&store, &data.path, data.portable);
        let shared = Arc::new(Shared {
            diagnostics: diagnostics.clone(),
            support_diagnostics: Default::default(),
            office_updates: Default::default(),
            external_import: Default::default(),
            telemetry,
            memory: Default::default(),
            store,
            tools: Registry::builtin(),
            events,
            agents: Agents::new(&data.path, SearchPath::system()),
            data_dir: data.path.clone(),
            portable: data.portable,
            secrets: Secrets::new(data),
            mcp: Default::default(),
            sessions: Mutex::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            clock: Arc::new(Clock::default()),
            engine_waits: Mutex::new(HashMap::new()),
            pool: Default::default(),
            sign_ins: Default::default(),
            schedules_changed: tokio::sync::Notify::new(),
            schedules_lock: Mutex::new(()),
            events_watch: Default::default(),
            servers: Default::default(),
            push: Default::default(),
            firing: Mutex::default(),
            network: Default::default(),
            remote: Default::default(),
            browser: Default::default(),
            spaces: Default::default(),
            eyes: Default::default(),
            vault: Default::default(),
            bridge: Default::default(),
        });
        shared.vault.reload(&shared.store, &shared.secrets);
        shared.eyes.logs.set_events(shared.events.clone());
        // Deleted in the undo window when Henia last closed: gone for good now.
        crate::deletion::purge_leftovers(&shared);
        // Waits and schedules need the runtime; without one (plain library use) they wait
        // for the next start.
        if tokio::runtime::Handle::try_current().is_ok() {
            shared.monitor_resources();
            for (id, wait) in waits {
                if let Ok(session) = shared.session(&id) {
                    session.resume_wait(wait);
                }
            }
            tokio::spawn(schedule::run(shared.clone()));
            tokio::spawn(crate::events::run(Arc::downgrade(&shared)));
            let tidied = shared.clone();
            tokio::task::spawn_blocking(move || crate::sandbox::tidy(&tidied));
            crate::merge_queue::resume(&shared);
            tokio::spawn(crate::review::run(shared.clone()));
            tokio::spawn(crate::push::watch_workspaces(
                Arc::downgrade(&shared),
                shared.events.subscribe(),
            ));
            // Usage data goes out a minute after start and then every fifteen minutes.
            let sender = Arc::downgrade(&shared);
            tokio::spawn(async move {
                let mut wait = Duration::from_secs(60);
                loop {
                    tokio::time::sleep(wait).await;
                    let Some(shared) = sender.upgrade() else {
                        return;
                    };
                    shared.telemetry_tick().await;
                    wait = telemetry::SEND_EVERY;
                }
            });
            for config in mcp::configs(&shared.store) {
                shared.connect_mcp(config);
            }
            // Agents carry their own model lists, so they are kept current: right after start
            // and then every six hours, sooner when something failed. The user's own CLIs
            // follow two minutes after start.
            let weak = Arc::downgrade(&shared);
            tokio::spawn(async move {
                let usual = Duration::from_secs(6 * 3600);
                let mut retry = Duration::from_secs(600);
                let mut before_clis = Duration::from_secs(110);
                let mut wait = Duration::from_secs(10);
                loop {
                    tokio::time::sleep(wait).await;
                    let Some(shared) = weak.upgrade() else {
                        return;
                    };
                    let (failed, done) = shared.update_agents().await;
                    drop(shared);
                    tokio::time::sleep(std::mem::take(&mut before_clis)).await;
                    let Some(shared) = weak.upgrade() else {
                        return;
                    };
                    shared.agents.update_clis(failed).await;
                    if done {
                        retry = Duration::from_secs(600);
                        wait = usual;
                    } else {
                        wait = retry;
                        retry = (retry * 2).min(usual);
                    }
                }
            });
            // Memory's records and limit, read again now and then while it is connected.
            let weak = Arc::downgrade(&shared);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(60)).await;
                    let Some(shared) = weak.upgrade() else {
                        return;
                    };
                    crate::memory::tick(&shared).await;
                }
            });
            // Build output of copies idle for a day, ten minutes after start and then hourly.
            let weak = Arc::downgrade(&shared);
            tokio::spawn(async move {
                let mut wait = Duration::from_secs(600);
                loop {
                    tokio::time::sleep(wait).await;
                    let Some(shared) = weak.upgrade() else {
                        return;
                    };
                    let _ =
                        crate::attempts::clean_idle_builds(&shared, crate::attempts::IDLE_BUILD_MS)
                            .await;
                    wait = Duration::from_secs(3600);
                }
            });
            // Rollback points past their age or the size limit.
            let weak = Arc::downgrade(&shared);
            tokio::task::spawn_blocking(move || {
                if let Some(shared) = weak.upgrade() {
                    let _ = shared.store.clean_checkpoints(&shared.data_dir);
                }
            });
            // Sessions stored before the search index existed, a step at a time.
            let weak = Arc::downgrade(&shared);
            tokio::task::spawn_blocking(move || loop {
                let Some(shared) = weak.upgrade() else {
                    return;
                };
                if !matches!(shared.store.index_backlog(), Ok(true)) {
                    return;
                }
                drop(shared);
                std::thread::sleep(Duration::from_millis(20));
            });
            let network = crate::network::settings(&shared.store);
            if network.enabled {
                if let Err(error) = crate::network::apply(&shared, &network) {
                    eprintln!("henia-core: {error}");
                }
            }
            if crate::remote::settings(&shared.store).enabled {
                if let Err(error) = crate::remote::apply(&shared) {
                    eprintln!("henia-core: {error}");
                }
            }
        }
        diagnostics.record("startup", "ready", "end", Some("ok"));
        OPEN_APPS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Arc::new(Self {
            shared,
            diagnostics_owner: Mutex::new(owner),
            counted: std::sync::atomic::AtomicBool::new(true),
        }))
    }

    pub(crate) fn from_shared(shared: Arc<Shared>) -> Arc<Self> {
        Arc::new(Self {
            shared,
            diagnostics_owner: Mutex::new(None),
            counted: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub fn diagnostics(&self) -> crate::diagnostics::Diagnostics {
        self.shared.diagnostics.clone()
    }

    pub(crate) fn shared(&self) -> Arc<Shared> {
        self.shared.clone()
    }

    /// The clock limit waits and schedules run on. Tests move it forward.
    pub fn clock(&self) -> Arc<Clock> {
        self.shared.clock.clone()
    }

    /// Usage data: consent, the queue and the sending.
    pub fn telemetry(&self) -> &telemetry::Telemetry {
        &self.shared.telemetry
    }

    /// Where long-term memory lives. Tests point it at a local server.
    #[doc(hidden)]
    /// What the hourly sweep does, with the idle time given: for tests.
    pub async fn clean_idle_builds(&self, idle_ms: u64) -> Result<u64, String> {
        crate::attempts::clean_idle_builds(&self.shared, idle_ms).await
    }

    #[doc(hidden)]
    /// The binary agents run as the stdio relay to Henia's tools; this executable unless
    /// set. Tests point it at `henia-core`.
    pub fn set_bridge_exe(&self, exe: std::path::PathBuf) {
        self.shared.bridge.set_exe(exe);
    }

    /// Tests: agents that take HTTP get the stdio relay too.
    pub fn set_bridge_stdio_only(&self, on: bool) {
        self.shared.bridge.set_stdio_only(on);
    }

    /// In the background: taking the rights back in a big folder takes a while.
    fn tidy_sandbox(&self) {
        let shared = self.shared.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = crate::sandbox::tidy(&shared) {
                eprintln!("henia: {error}");
            }
        });
    }

    pub fn set_memory_url(&self, url: &str) -> Result<(), String> {
        crate::memory::set_url(&self.shared, url)
    }

    /// Sends what waits now, with today's summary when it is due.
    pub async fn flush_telemetry(&self) {
        self.shared.telemetry_tick().await;
    }

    /// Call when Henia closes: counts how long it was open and sends what waits.
    pub async fn close(&self) {
        self.shared
            .diagnostics
            .record("core", "shutdown", "begin", None);
        let shared = &self.shared;
        shared.events_watch.stop.cancel();
        shared.servers.close_all();
        shared.office_updates.shutdown().await;
        shared.pool.stop();
        let sessions: Vec<_> = lock(&shared.sessions).values().cloned().collect();
        for session in sessions {
            session.stop();
        }
        shared.mcp.shutdown().await;
        if shared.telemetry.is_on() {
            let minutes = now_ms().saturating_sub(shared.telemetry.started_at) / 60_000;
            let sessions_open = shared.store.load_sessions().map_or(0, |s| s.len()) as u64;
            shared.telemetry.record(telemetry::Event::AppSession {
                minutes,
                sessions_open,
            });
        }
        // Closing must not wait long for a slow network.
        let _ = tokio::time::timeout(Duration::from_secs(5), shared.telemetry_tick()).await;
        shared.browser.stop().await;
        shared.eyes.close().await;
        crate::hardware::stop_all();
        // The list of children is shared by the whole process. Only the last app to close
        // stops them: tests run many apps side by side, and one app's shutdown would kill
        // the children of the rest.
        let counted = self
            .counted
            .swap(false, std::sync::atomic::Ordering::SeqCst);
        if !counted || OPEN_APPS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            crate::process::stop_all();
        }
        self.shared
            .diagnostics
            .record("core", "shutdown", "end", Some("ok"));
        let owner = lock(&self.diagnostics_owner).take();
        if let Some(owner) = owner {
            let _ =
                tokio::task::spawn_blocking(move || owner.shutdown(Duration::from_secs(2))).await;
        }
    }

    /// Events of all sessions as `(session_id, event)`.
    pub fn subscribe(&self) -> broadcast::Receiver<(String, Event)> {
        self.shared.events.subscribe()
    }

    fn session(&self, id: &str) -> Result<Arc<Session>, String> {
        self.shared.session(id)
    }

    /// The project and permission mode a task takes from the session it is made from.
    /// A task that continues a session needs that session.
    fn schedule_origin(
        &self,
        new: &henia_protocol::NewSchedule,
    ) -> Result<schedule::Origin, String> {
        let session = match new.session_id.is_empty() {
            true => None,
            false => Some(self.session(&new.session_id)?),
        };
        if session.is_none() && new.mode.unwrap_or_default() == henia_protocol::TaskMode::Continue {
            return Err("A task that goes on in one session needs that session.".into());
        }
        let info = session.map(|s| s.info());
        Ok(schedule::Origin {
            project_path: info
                .as_ref()
                .map(|i| i.project_path.clone())
                .unwrap_or_default(),
            permission_mode: info.map(|i| i.permission_mode),
        })
    }

    /// Executes one protocol command. `Err` is a message for the user.
    /// Puts a session on a model. `remember` is the computer's own choice: it becomes the
    /// model new sessions start with. A phone's choice (`remember` false) stays with its
    /// session and must be one the computer offers.
    pub(crate) async fn set_model(
        &self,
        session_id: String,
        provider_id: String,
        model: String,
        remember: bool,
    ) -> Result<ResponseData, String> {
        let shared = &self.shared;
        let store = &shared.store;
        let session = self.session(&session_id)?;
        if session.is_agent() {
            session.set_agent_option(None, &model).await?;
            return Ok(ResponseData::Ok);
        }
        // A phone's choice is checked here, where it runs: only a model the computer offers.
        let target = henia_protocol::RunTarget::Henia {
            provider_id: provider_id.clone(),
            model: model.clone(),
        };
        if !remember && !crate::engines::phone_target_may(shared, &target) {
            return Err(
                "Not allowed from the network: only a model enabled on the computer.".into(),
            );
        }
        shared.record(&provider_id)?;
        let info = shared.model_info(&provider_id, &model).await;
        // New top-level sessions start with the model chosen last.
        if remember && session.info().parent_id.is_none() {
            store.set_setting(DEFAULT_PROVIDER, Some(&provider_id))?;
            store.set_setting(DEFAULT_MODEL, Some(&model))?;
            let info_json = info
                .as_ref()
                .and_then(|info| serde_json::to_string(info).ok());
            store.set_setting(DEFAULT_MODEL_INFO, info_json.as_deref())?;
        }
        session.set_model(provider_id, model, info);
        Ok(ResponseData::Ok)
    }

    pub async fn handle(&self, command: Command) -> Result<ResponseData, String> {
        let diagnostic = self.shared.diagnostics.command(&command);
        // Library callers may open App before entering their async runtime.
        self.shared.monitor_resources();
        let feature = feature_of(&command);
        let result =
            crate::diagnostics::trace_command(diagnostic.context(), self.run(command)).await;
        if let (Some(feature), Ok(_)) = (feature, &result) {
            self.shared
                .telemetry
                .record(telemetry::Event::Feature { name: feature });
        }
        diagnostic.finish(result.is_ok());
        result
    }

    async fn run(&self, command: Command) -> Result<ResponseData, String> {
        let shared = &self.shared;
        let store = &shared.store;
        match command {
            command @ (Command::ListSpaces
            | Command::ListSshHosts
            | Command::CheckSshHost { .. }
            | Command::SshServer { .. }
            | Command::ConnectSpaceRuntime { .. }
            | Command::OpenSpaceRuntime { .. }
            | Command::CloseSpaceRuntime { .. }
            | Command::SpaceFiles { .. }
            | Command::SpaceEdit { .. }
            | Command::SpaceCoreSend { .. }
            | Command::SaveSpace { .. }
            | Command::DeleteSpace { .. }
            | Command::OpenSpace { .. }
            | Command::CloseSpace { .. }
            | Command::RefreshSpace { .. }
            | Command::RefreshSpaceProjects { .. }
            | Command::SpaceInput { .. }
            | Command::SetSpaceViewport { .. }
            | Command::ListSpaceSessions { .. }
            | Command::OpenSpaceTerminal { .. }
            | Command::WriteSpaceTerminal { .. }
            | Command::ResizeSpaceTerminal { .. }
            | Command::GetSpaceSessionEvents { .. }) => Box::pin(crate::spaces::run(shared, command)).await,
            Command::ListSessions => Ok(ResponseData::Sessions {
                sessions: store
                    .load_sessions()?
                    .into_iter()
                    .filter(|s| s.deleted_at.is_none())
                    .collect(),
            }),
            Command::CreateSession {
                project_path,
                agent_id,
                parent_id,
                target,
                group_id,
            } => {
                let parent = parent_id.map(|id| self.session(&id)).transpose()?;
                // An unknown group would list the session nowhere: start it ungrouped.
                let group_id = group_id.filter(|id| {
                    crate::groups::list(store).is_ok_and(|g| g.iter().any(|g| &g.id == id))
                });
                let kind = if parent.is_some() {
                    SessionKind::Subsession
                } else {
                    SessionKind::Main
                };
                let session = shared
                    .create_session(NewSession {
                        project_path,
                        agent_id,
                        target,
                        parent,
                        kind,
                        parent_call_id: None,
                        agent_type: None,
                        workspace_id: None,
                        group_id,
                    })
                    .await?;
                Ok(ResponseData::Session {
                    session: Box::new(session.snapshot()),
                })
            }
            Command::OpenExternalSession { project_path, agent_id, external_id, title } => {
                let source = uuid::Uuid::parse_str(&external_id).map_err(|_| "The CLI conversation ID is not a UUID.")?.to_string();
                let project = std::path::absolute(&project_path).map_err(|e| e.to_string())?;
                let mapping = format!("external_session:{agent_id}:{source}:{}", project.display());
                let _guard = shared.external_import.lock().await;
                let existing = store.setting(&mapping)?.and_then(|id| shared.session(&id).ok()).filter(|s| s.info().deleted_at.is_none());
                let session = if let Some(session) = existing {
                    if session.info().archived_at.is_some() { session.mark(|info| info.archived_at = None); }
                    session
                } else {
                    let session = shared.create_session_inner(NewSession {
                        project_path: project.display().to_string(), agent_id: Some(agent_id), target: None,
                        parent: None, kind: SessionKind::Main, parent_call_id: None, agent_type: None,
                        workspace_id: None, group_id: None,
                    }, Some(&source)).await?;
                    session.set_title(if title.trim().is_empty() { "Imported conversation".into() } else { title.chars().take(200).collect() });
                    store.set_setting(&mapping, Some(&session.id))?;
                    session
                };
                session.agent_models().await?;
                Ok(ResponseData::Session { session: Box::new(session.snapshot()) })
            }
            Command::GetSessionPage { session_id, cursor } => {
                let session = self.session(&session_id)?;
                let shared = Arc::clone(shared);
                let page = crate::history::run(move || crate::history::page(
                    &shared, &session_id, &session, cursor.as_deref())).await?;
                Ok(ResponseData::SessionPage { page: Box::new(page) })
            }
            Command::GetSessionContent { session_id, revision, content_id, offset } => {
                let session = self.session(&session_id)?;
                let shared = Arc::clone(shared);
                let content = crate::history::run(move || {
                    let _session = session;
                    crate::history::content(&shared, &session_id, &revision, &content_id, offset)
                }).await?;
                Ok(ResponseData::SessionContent { content })
            }
            Command::GetSession { session_id } => Ok(ResponseData::Session {
                session: Box::new(self.session(&session_id)?.snapshot()),
            }),
            Command::SendMessage {
                session_id,
                text,
                delivery,
            } => {
                if text.trim().is_empty() {
                    return Err("The message is empty.".into());
                }
                let delivery = delivery.unwrap_or(Delivery::Queue);
                let session = self.session(&session_id)?;
                crate::attempts::copy_is_there(shared, &session.info())?;
                let queue_id = session.send_message(text, delivery)?;
                Ok(ResponseData::MessageAccepted { queue_id })
            }
            Command::SendNow {
                session_id,
                queue_id,
            } => {
                self.session(&session_id)?.send_now(&queue_id)?;
                Ok(ResponseData::Ok)
            }
            Command::CaptureReview { session_id } => {
                let session = self.session(&session_id)?;
                let draft = store.review_draft(&session_id)?;
                let capture = if shared.eyes.is_open().await && crate::review::owner_matches(shared.eyes.owner().as_deref(), &session_id) {
                    Some(session.review_capture().await?)
                } else { None };
                Ok(ResponseData::ReviewCapture { draft, capture })
            }
            Command::ReviewAction { session_id, action, args } => {
                let session = self.session(&session_id)?;
                if action == crate::review::SECOND_OPINION {
                    let wanted = serde_json::from_value(args).map_err(|e| e.to_string())?;
                    crate::second_opinion::ask(shared, &session_id, wanted).await?;
                    return Ok(ResponseData::ReviewCapture { draft: store.review_draft(&session_id)?, capture: None });
                }
                if !matches!(action.as_str(), "click" | "key" | "scroll" | "type") {
                    return Err("Review supports click, key, scroll and type.".into());
                }
                if !crate::review::owner_matches(shared.eyes.owner().as_deref(), &session_id) {
                    return Err("Open the app in this session before using review controls.".into());
                }
                let capture = session.review_action(&action, args).await?;
                Ok(ResponseData::ReviewCapture { draft: store.review_draft(&session_id)?, capture: Some(capture) })
            }
            Command::AddReviewComment { session_id, comment } => {
                let _feedback_guard = lock(&crate::review::FEEDBACK_LOCK);
                self.session(&session_id)?;
                let allowed = shared.data_dir.join("app").join(&session_id).canonicalize().map_err(|e| e.to_string())?;
                let shot = std::path::PathBuf::from(&comment.frame_path).canonicalize().map_err(|e| e.to_string())?;
                if !shot.starts_with(&allowed) || shot.extension().and_then(|x| x.to_str()) != Some("png") {
                    return Err("The screenshot does not belong to this session.".into());
                }
                let mut draft = store.review_draft(&session_id)?;
                crate::review::add(&mut draft, comment)?;
                store.save_review_draft(&session_id, &draft)?;
                Ok(ResponseData::ReviewDraft { draft })
            }
            Command::RemoveReviewComment { session_id, comment_id } => {
                let _feedback_guard = lock(&crate::review::FEEDBACK_LOCK);
                self.session(&session_id)?;
                let mut draft = store.review_draft(&session_id)?;
                crate::review::remove(&mut draft, &comment_id);
                store.save_review_draft(&session_id, &draft)?;
                Ok(ResponseData::ReviewDraft { draft })
            }
            Command::ResolveReviewComment { session_id, comment_id, resolved } => {
                let _feedback_guard = lock(&crate::review::FEEDBACK_LOCK);
                self.session(&session_id)?;
                let mut draft = store.review_draft(&session_id)?;
                crate::review::resolve(&mut draft, &comment_id, resolved);
                store.save_review_draft(&session_id, &draft)?;
                Ok(ResponseData::ReviewDraft { draft })
            }
            Command::SubmitReview { session_id } => {
                let _feedback_guard = lock(&crate::review::FEEDBACK_LOCK);
                let session = self.session(&session_id)?;
                let mut draft = store.review_draft(&session_id)?;
                let text = crate::review::compose_message(&draft)?;
                crate::attempts::copy_is_there(shared, &session.info())?;
                let original = draft.clone();
                crate::review::mark_submitted(&mut draft);
                store.save_review_draft(&session_id, &draft)?;
                let queue_id = match session.send_message(text, Delivery::Queue) {
                    Ok(queue_id) => queue_id,
                    Err(error) => {
                        let _ = store.save_review_draft(&session_id, &original);
                        return Err(error);
                    }
                };
                Ok(ResponseData::MessageAccepted { queue_id })
            }
            Command::CancelQueued {
                session_id,
                queue_id,
            } => {
                self.session(&session_id)?.cancel_queued(&queue_id)?;
                Ok(ResponseData::Ok)
            }
            Command::Stop { session_id } => {
                let session = self.session(&session_id)?;
                session.withdraw_waiting_questions();
                session.stop();
                Ok(ResponseData::Ok)
            }
            Command::PromoteSubagent { session_id } => {
                self.session(&session_id)?.promote()?;
                Ok(ResponseData::Ok)
            }
            Command::ResolvePermission {
                session_id,
                request_id,
                decision,
            } => {
                self.session(&session_id)?
                    .resolve_permission(&request_id, decision)?;
                Ok(ResponseData::Ok)
            }
            Command::GetPushKey => Ok(ResponseData::PushKey {
                public_key: crate::push::public_key(&shared.data_dir)?,
            }),
            // Answered by the phone's own connection, which knows the device.
            Command::SetPushSubscription { .. } => {
                Err("Only a phone of remote access asks for notifications.".into())
            }
            Command::AnswerQuestion {
                session_id,
                question_id,
                answer,
            } => {
                self.session(&session_id)?
                    .answer_question(&question_id, answer)?;
                Ok(ResponseData::Ok)
            }
            Command::SetPermissionMode { session_id, mode } => {
                let session = self.session(&session_id)?;
                session.set_permission_mode(mode)?;
                crate::review::on_mode_change(shared, &session, mode).await?;
                if session.is_agent() {
                    session.sync_agent_mode(mode).await?;
                }
                Ok(ResponseData::Ok)
            }
            Command::ListProviders => Ok(ResponseData::Providers {
                providers: store
                    .providers()?
                    .into_iter()
                    .map(|record| shared.provider_info(record))
                    .collect(),
            }),
            Command::SaveProvider { provider } => Ok(ResponseData::Provider {
                provider: self.save_provider(provider)?,
            }),
            Command::TestProvider { provider_id } => {
                Ok(match shared.refresh_models(&provider_id).await {
                    Ok(catalog) => ResponseData::ProviderTest {
                        ok: true,
                        message: format!(
                            "The provider answered with {} models. The API key is checked on the first chat request.",
                            catalog.models.iter().filter(|m| !m.removed).count()
                        ),
                    },
                    Err(message) => ResponseData::ProviderTest { ok: false, message },
                })
            }
            Command::ListProviderPresets => Ok(ResponseData::ProviderPresets {
                presets: catalog::presets(),
            }),
            Command::ListModels { provider_id } => Ok(ResponseData::Models {
                models: shared.enabled_models(&provider_id).await?,
            }),
            Command::GetModelCatalog { provider_id } => {
                shared.record(&provider_id)?;
                Ok(ResponseData::ModelCatalog {
                    catalog: shared.catalog(&provider_id)?,
                })
            }
            Command::RefreshModels { provider_id } => Ok(ResponseData::ModelCatalog {
                catalog: shared.refresh_models(&provider_id).await?,
            }),
            Command::SetModelsEnabled {
                provider_id,
                models,
                enabled,
            } => {
                let mut catalog = shared.catalog(&provider_id)?;
                catalog::set_enabled(&mut catalog, models.as_deref(), enabled);
                store.set_json_setting(&catalog_key(&provider_id), &catalog)?;
                Ok(ResponseData::ModelCatalog { catalog })
            }
            Command::ListSessionModels { session_id } => {
                let session = self.session(&session_id)?;
                if session.is_agent() {
                    return Ok(ResponseData::Models {
                        models: session.agent_models().await?,
                    });
                }
                let provider_id = session
                    .info()
                    .provider_id
                    .ok_or("No provider is selected for this session.")?;
                Ok(ResponseData::Models {
                    models: shared.enabled_models(&provider_id).await?,
                })
            }
            Command::SetAgentOption {
                session_id,
                option_id,
                value,
            } => {
                let session = self.session(&session_id)?;
                if !session.is_agent() {
                    return Err("This session runs on Henia's own engine.".into());
                }
                session.set_agent_option(Some(&option_id), &value).await?;
                Ok(ResponseData::Ok)
            }
            Command::DetectAgents => Ok(ResponseData::Agents {
                agents: shared.agents.detect(&shared.custom_agents()?).await,
            }),
            Command::SaveCustomAgent { agent } => {
                let id = agent.id.trim();
                if id.is_empty() || agent.command.trim().is_empty() {
                    return Err("A custom agent needs an id and a command.".into());
                }
                let mut custom = shared.custom_agents()?;
                custom.retain(|a| a.id != id);
                custom.push(CustomAgent {
                    id: id.to_string(),
                    ..agent
                });
                store.set_json_setting(CUSTOM_AGENTS, &custom)?;
                Ok(ResponseData::Ok)
            }
            Command::GetAgentRegistry { refresh } => {
                if refresh {
                    let url = std::env::var("HENIA_ACP_REGISTRY_URL")
                        .unwrap_or_else(|_| agents::REGISTRY_URL.to_string());
                    let body = agents::download_registry(&url).await?;
                    store.set_json_setting(
                        AGENT_REGISTRY,
                        &json!({ "fetched_at": now_ms(), "body": body }),
                    )?;
                }
                let cached = shared.registry()?;
                Ok(ResponseData::AgentRegistry {
                    registry: shared
                        .agents
                        .registry(cached.as_ref().map(|(body, at)| (body, *at))),
                })
            }
            Command::InstallAgent { agent_id } => {
                let cached = shared.registry()?;
                let (command, output) = shared
                    .agents
                    .install(&agent_id, cached.as_ref().map(|(body, _)| body))
                    .await?;
                Ok(ResponseData::AgentInstalled { command, output })
            }
            Command::ImportInventory { project_path } => {
                let roots = inventory::Roots::system().ok_or("Cannot find the home folder.")?;
                let project = project_path.map(PathBuf::from);
                let items = tokio::task::spawn_blocking(move || {
                    inventory::scan(&roots, project.as_deref())
                })
                .await
                .map_err(|e| e.to_string())?;
                Ok(ResponseData::Inventory {
                    items,
                    notes: vec![inventory::CLOUD_CONNECTORS.to_string()],
                })
            }
            Command::GetDelegationSettings { project_path } => {
                let (settings, project_specific) =
                    delegate::settings(store, project_path.as_deref())?;
                Ok(ResponseData::DelegationSettings {
                    settings,
                    project_specific,
                })
            }
            Command::SetDelegationSettings {
                project_path,
                settings,
            } => {
                delegate::save_settings(store, project_path.as_deref(), &settings)?;
                Ok(ResponseData::Ok)
            }
            Command::GetSandbox { project_path } => Ok(ResponseData::Sandbox {
                view: crate::sandbox::view(store, project_path.as_deref())?,
            }),
            Command::SetSandbox {
                project_path,
                settings,
            } => {
                crate::sandbox::save(shared, project_path.as_deref(), settings)?;
                self.tidy_sandbox();
                Ok(ResponseData::Ok)
            }
            Command::ListAgentTypes => Ok(ResponseData::AgentTypes {
                types: delegate::agent_types(store)?,
            }),
            Command::SaveAgentType { agent_type } => {
                delegate::save_agent_type(store, agent_type)?;
                Ok(ResponseData::Ok)
            }
            Command::GetUsage { session_id } => Ok(ResponseData::Usage {
                report: shared.usage_report(session_id.as_deref())?,
            }),
            Command::GetLimits => Ok(ResponseData::Limits {
                limits: shared.limits()?,
            }),
            Command::ListPermissionRules { project_path } => Ok(ResponseData::PermissionRules {
                rules: store
                    .all_rules()?
                    .into_iter()
                    .filter(|(project, _)| project_path.as_ref().is_none_or(|p| p == project))
                    .map(|(project_path, rule)| henia_protocol::PermissionRule { project_path, rule })
                    .collect(),
            }),
            Command::DeletePermissionRule { project_path, rule } => {
                if !store.delete_rule(&project_path, &rule)? {
                    return Err("There is no such rule for this project.".into());
                }
                Ok(ResponseData::Ok)
            }
            Command::GetAppInfo => {
                let agents = shared.agents.detect(&shared.custom_agents()?).await;
                Ok(ResponseData::AppInfo {
                    info: henia_protocol::AppInfo {
                        core_version: env!("CARGO_PKG_VERSION").to_string(),
                        protocol_version: henia_protocol::PROTOCOL_VERSION,
                        data_path: shared.data_dir.display().to_string(),
                        portable: shared.portable,
                        os: std::env::consts::OS.to_string(),
                        harnesses: agents
                            .into_iter()
                            .filter(|a| a.executable.is_some())
                            .map(|a| henia_protocol::HarnessInfo {
                                id: a.id,
                                name: a.name,
                                executable: a.executable,
                                version: a.version,
                            })
                            .collect(),
                    },
                })
            }
            Command::GetComputerUse => Ok(ResponseData::ComputerUse {
                status: crate::computer::status(store),
            }),
            Command::SetComputerUse { enabled } => Ok(ResponseData::ComputerUse {
                status: crate::computer::set_enabled(store, enabled)?,
            }),
            Command::GetBrowser => Ok(ResponseData::Browser {
                browser: shared.browser.status(&shared.data_dir).await,
            }),
            Command::StartBrowser => {
                shared.browser.start(shared).await?;
                shared.browser_changed().await
            }
            Command::StopBrowser => {
                shared.browser.stop().await;
                shared.browser_changed().await
            }
            Command::DownloadBrowser => {
                crate::browser::download(&shared.data_dir).await?;
                shared.browser_changed().await
            }
            Command::SetBrowserControl { control } => {
                shared.browser.set_control(control);
                shared.browser_changed().await
            }
            Command::SetBrowserViewport { width, height } => {
                shared.browser.set_viewport(width, height).await?;
                let page = shared.browser.page().await?;
                let _ = shared.events.send((String::new(), Event::BrowserFrame {
                    frame: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, &page.png),
                    width: page.width,
                    height: page.height,
                }));
                shared.browser_changed().await
            }
            Command::CaptureBrowserReview { session_id } => {
                self.session(&session_id)?;
                let directory = shared.data_dir.join("app").join(&session_id);
                let capture = shared.browser.capture_review(&directory).await?;
                Ok(ResponseData::ReviewCapture {
                    draft: store.review_draft(&session_id)?,
                    capture: Some(capture),
                })
            }
            Command::BrowserInput { input } => {
                shared.browser.input(input).await?;
                shared.browser_changed().await
            }
            Command::ListBrowserSites => Ok(ResponseData::BrowserSites {
                sites: crate::browser::sites(store),
            }),
            Command::ForgetBrowserSite { origin } => {
                crate::browser::set_site(store, &origin, None)?;
                Ok(ResponseData::Ok)
            }
            Command::GetNetworkSettings => Ok(ResponseData::Network {
                settings: crate::network::settings(store),
                address: shared.network.address(),
                encrypted: false,
            }),
            Command::SetNetworkSettings { settings } => {
                crate::network::save_settings(shared, &settings)?;
                Ok(ResponseData::Network {
                    settings,
                    address: shared.network.address(),
                    encrypted: false,
                })
            }
            Command::StartPairing => Ok(ResponseData::Pairing {
                pairing: crate::network::start_pairing(shared),
            }),
            Command::ListDevices => Ok(ResponseData::Devices {
                devices: crate::network::devices(store),
            }),
            Command::RevokeDevice { device_id } => {
                crate::network::revoke(shared, &device_id)?;
                Ok(ResponseData::Ok)
            }
            Command::GetRemote => Ok(ResponseData::Remote {
                status: crate::remote::status(shared),
            }),
            Command::SetRemote { settings } => Ok(ResponseData::Remote {
                status: crate::remote::save_settings(shared, settings)?,
            }),
            Command::StartRemotePairing => Ok(ResponseData::RemotePairing {
                pairing: crate::remote::start_pairing(shared)?,
            }),
            Command::RevokeRemoteDevice { device_id } => Ok(ResponseData::Remote {
                status: crate::remote::revoke(shared, &device_id)?,
            }),
            Command::SetRemoteRecoveryKey { device_id, public_key } => {
                crate::remote::set_recovery_key(shared, &device_id, &public_key)?;
                Ok(ResponseData::Ok)
            }
            Command::ForkRemoteDevice {
                device_id,
                public_key,
                name,
            } => {
                let (device_id, token) =
                    crate::remote::fork_device(shared, &device_id, &public_key, &name)?;
                Ok(ResponseData::RemoteDeviceForked { device_id, token })
            }
            Command::ForgetRemote => Ok(ResponseData::Remote {
                status: crate::remote::forget(shared).await?,
            }),
            Command::GetGenerationSettings => Ok(ResponseData::GenerationSettings {
                settings: crate::generate::settings(store),
            }),
            Command::SetGenerationSettings { settings } => {
                if let Some(provider_id) = &settings.provider_id {
                    shared.record(provider_id)?;
                }
                crate::generate::save_settings(store, &settings)?;
                Ok(ResponseData::Ok)
            }
            Command::GetAutoSettings => Ok(ResponseData::AutoSettings {
                settings: crate::auto::settings(store),
            }),
            Command::SetAutoSettings { settings } => {
                if let Some(provider_id) = &settings.judge_provider_id {
                    shared.record(provider_id)?;
                }
                crate::auto::save_settings(store, &settings)?;
                Ok(ResponseData::Ok)
            }
            Command::ApplyImport {
                choices,
                with_secrets,
            } => Ok(ResponseData::ImportReport {
                results: inventory::apply(shared, choices, with_secrets).await,
            }),
            Command::ListSkills { project_path } => Ok(ResponseData::Skills {
                skills: skills::list(&shared.data_dir, project_path.as_deref().map(std::path::Path::new), store),
            }),
            Command::SetSkillEnabled { skill_id, enabled } => {
                skills::set_enabled(store, &skill_id, enabled)?;
                Ok(ResponseData::Ok)
            }
            Command::ListMcpServers => Ok(ResponseData::McpServers {
                servers: mcp::configs(store)
                    .iter()
                    .filter(|c| c.id != crate::memory::SERVER_ID)
                    .map(|c| shared.mcp_info(c))
                    .collect(),
            }),
            Command::SaveMcpServer { server } => {
                let config = mcp::save(store, &shared.secrets, server)?;
                shared.mcp.connect(&config, store, &shared.secrets, &shared.pool).await;
                let config = shared.mcp_config(&config.id)?;
                let server = shared.mcp_info(&config);
                let _ = shared.events.send((String::new(), Event::McpServerUpdated { server: server.clone() }));
                Ok(ResponseData::McpServer { server })
            }
            Command::DeleteMcpServer { server_id } => {
                shared.mcp.disconnect(&server_id).await;
                mcp::delete(store, &shared.secrets, &server_id)?;
                Ok(ResponseData::Ok)
            }
            Command::ReconnectMcpServer { server_id } => {
                let config = shared.mcp_config(&server_id)?;
                shared.mcp.connect(&config, store, &shared.secrets, &shared.pool).await;
                let server = shared.mcp_info(&shared.mcp_config(&server_id)?);
                let _ = shared.events.send((String::new(), Event::McpServerUpdated { server: server.clone() }));
                Ok(ResponseData::McpServer { server })
            }
            Command::ListMcpTools { server_id } => Ok(ResponseData::McpTools {
                tools: shared.mcp.tools(&server_id)?,
            }),
            Command::ListMcpResources { server_id } => Ok(ResponseData::McpResources {
                resources: shared.mcp.resources(&server_id).await?,
            }),
            Command::ReadMcpResource { server_id, uri } => Ok(ResponseData::McpText {
                text: shared.mcp.read_resource(&server_id, &uri).await?,
            }),
            Command::ListMcpPrompts { server_id } => Ok(ResponseData::McpPrompts {
                prompts: shared.mcp.prompts(&server_id).await?,
            }),
            Command::GetMcpPrompt {
                server_id,
                name,
                arguments,
            } => Ok(ResponseData::McpText {
                text: shared.mcp.prompt(&server_id, &name, &arguments).await?,
            }),
            Command::McpServerIcon { server_id } => {
                let config = shared.mcp_config(&server_id)?;
                let icon = match &config.transport {
                    McpTransport::Http { url } | McpTransport::Sse { url } => {
                        crate::mcp_icon::icon(&shared.data_dir, url).await
                    }
                    McpTransport::Stdio { .. } => None,
                };
                Ok(ResponseData::McpIcon { icon })
            }
            Command::McpLogin { server_id } => {
                let config = shared.mcp_config(&server_id)?;
                let url = match &config.transport {
                    McpTransport::Http { url } | McpTransport::Sse { url } => url.clone(),
                    McpTransport::Stdio { .. } => return Err("A local server needs no sign-in.".into()),
                };
                let sign_in = oauth::start(&url, shared.mcp.resource_metadata(&server_id)).await?;
                oauth::open_browser(&sign_in.url);
                let waiting = shared.clone();
                let done = sign_in.done;
                tokio::spawn(async move {
                    match done.await {
                        Ok(Ok(tokens)) => {
                            let json = serde_json::to_string(&tokens).unwrap_or_default();
                            let _ = waiting.secrets.set(&mcp::token_key(&config.id), Some(&json));
                            waiting.connect_mcp(config);
                        }
                        other => {
                            let error = match other {
                                Ok(Err(error)) => error,
                                _ => "The sign-in was abandoned.".into(),
                            };
                            let mut server = waiting.mcp_info(&config);
                            server.error = Some(error);
                            let _ = waiting.events.send((String::new(), Event::McpServerUpdated { server }));
                        }
                    }
                });
                Ok(ResponseData::McpLoginStarted { url: sign_in.url })
            }
            Command::McpLogout { server_id } => {
                shared.secrets.set(&mcp::token_key(&server_id), None)?;
                let config = shared.mcp_config(&server_id)?;
                shared.mcp.connect(&config, store, &shared.secrets, &shared.pool).await;
                Ok(ResponseData::Ok)
            }
            Command::GetUsageSummary => Ok(ResponseData::UsageSummary {
                summary: shared.usage_summary(),
            }),
            Command::ContinueNow { session_id } => {
                self.session(&session_id)?.continue_now()?;
                Ok(ResponseData::Ok)
            }
            Command::ListSecrets => Ok(ResponseData::Secrets {
                secrets: crate::vault::list(store, &shared.secrets),
            }),
            Command::SaveSecret { secret } => {
                crate::vault::save(store, &shared.secrets, &shared.vault, secret, now_ms())?;
                Ok(ResponseData::Secrets {
                    secrets: crate::vault::list(store, &shared.secrets),
                })
            }
            Command::DeleteSecret { id } => {
                crate::vault::delete(store, &shared.secrets, &shared.vault, &id)?;
                Ok(ResponseData::Secrets {
                    secrets: crate::vault::list(store, &shared.secrets),
                })
            }
            Command::CancelToolWait {
                session_id: _,
                wait_id,
            } => {
                crate::wait::cancel(&wait_id)?;
                Ok(ResponseData::Ok)
            }
            Command::CancelWait { session_id } => {
                self.session(&session_id)?.cancel_wait()?;
                Ok(ResponseData::Ok)
            }
            Command::GetLimitSettings => Ok(ResponseData::LimitSettings {
                settings: limit_settings(store),
            }),
            Command::SetLimitSettings { settings } => {
                store.set_json_setting(LIMIT_SETTINGS, &settings)?;
                Ok(ResponseData::Ok)
            }
            Command::GetLook => Ok(ResponseData::Look {
                look: store.json_setting("ui_look")?,
            }),
            Command::SetLook { look } => {
                let known = matches!(look.theme.as_str(), "dark" | "light")
                    && [Some(&look.dark), Some(&look.light), look.bubble_dark.as_ref(), look.bubble_light.as_ref()]
                        .into_iter()
                        .flatten()
                        .all(|id| id.len() <= 40);
                if !known {
                    return Err("Unknown look.".into());
                }
                store.set_json_setting("ui_look", &look)?;
                Ok(ResponseData::Ok)
            }
            Command::GetCompactionSettings => Ok(ResponseData::CompactionSettings {
                settings: crate::agent::compact::settings(store),
            }),
            Command::SetCompactionSettings { settings } => {
                crate::agent::compact::set_settings(store, &settings)?;
                Ok(ResponseData::Ok)
            }
            Command::CompactSession { session_id } => {
                self.session(&session_id)?.compact_now().await?;
                Ok(ResponseData::Ok)
            }
            Command::ListRules { project_path } => Ok(ResponseData::Rules {
                rules: self
                    .shared
                    .project_rules(&project_path)?
                    .into_iter()
                    .map(|r| r.file)
                    .collect(),
            }),
            Command::SetRuleEnabled {
                project_path,
                path,
                enabled,
            } => {
                crate::rules::set_enabled(store, &project_path, &path, enabled)?;
                Ok(ResponseData::Ok)
            }
            Command::GetProjectCard { project_path } => {
                let card = crate::card::get(store, &project_path);
                let draft = match card {
                    Some(_) => None,
                    None => {
                        let rules = self.shared.project_rules(&project_path)?;
                        Some(crate::card::draft(Path::new(&project_path), &rules))
                    }
                };
                Ok(ResponseData::ProjectCard { card, draft })
            }
            Command::SaveProjectCard { project_path, card } => {
                crate::card::save(store, &project_path, &card)?;
                Ok(ResponseData::Ok)
            }
            Command::AddCardDecision { project_path, text } => {
                let rules = self.shared.project_rules(&project_path)?;
                let card = crate::card::add_decision(store, &project_path, &rules, &text)?;
                Ok(ResponseData::ProjectCard {
                    card: Some(card),
                    draft: None,
                })
            }
            Command::PreviewCardSpread { project_path } => Ok(ResponseData::CardSpread {
                files: crate::card::preview(store, &project_path)?,
            }),
            Command::ApplyCardSpread {
                project_path,
                files,
            } => Ok(ResponseData::CardSpread {
                files: crate::card::apply(store, &project_path, &files)?,
            }),
            Command::GetPromises { project_path } => Ok(ResponseData::Promises {
                promises: crate::promises::list(store, &project_path)?,
            }),
            Command::DeletePromise { project_path, id } => {
                crate::promises::delete(store, &project_path, id)?;
                Ok(ResponseData::Promises {
                    promises: crate::promises::list(store, &project_path)?,
                })
            }
            Command::GetKnowledge { project_path } => Ok(ResponseData::Knowledge {
                knowledge: crate::knowledge::view(store, &project_path),
            }),
            Command::SetKnowledge {
                project_path,
                knowledge,
            } => {
                crate::knowledge::set(store, &project_path, &knowledge)?;
                Ok(ResponseData::Knowledge {
                    knowledge: crate::knowledge::view(store, &project_path),
                })
            }
            Command::SetSessionScope { session_id, scope } => {
                self.session(&session_id)?.set_scope(scope);
                Ok(ResponseData::Ok)
            }
            Command::GetHooks { project_path } => Ok(ResponseData::Hooks {
                hooks: crate::hooks::view(store, &project_path),
            }),
            Command::SaveHooks {
                project_path,
                hooks,
            } => {
                crate::hooks::save(store, &project_path, &hooks)?;
                Ok(ResponseData::Hooks {
                    hooks: crate::hooks::view(store, &project_path),
                })
            }
            Command::TrustProjectHooks {
                project_path,
                trusted,
                hash,
            } => {
                crate::hooks::trust(store, &project_path, trusted, hash.as_deref())?;
                Ok(ResponseData::Hooks {
                    hooks: crate::hooks::view(store, &project_path),
                })
            }
            Command::GetStyles => Ok(ResponseData::Styles {
                styles: crate::styles::view(store),
            }),
            Command::SetStyles { settings } => {
                crate::styles::set(store, &settings)?;
                Ok(ResponseData::Styles {
                    styles: crate::styles::view(store),
                })
            }
            Command::ListProjectGroups => groups_response(store),
            Command::CreateProjectGroup { name } => {
                crate::groups::create(store, &name)?;
                groups_response(store)
            }
            Command::RenameProjectGroup { group_id, name } => {
                crate::groups::rename(store, &group_id, &name)?;
                groups_response(store)
            }
            Command::ReorderProjectGroups { group_ids } => {
                crate::groups::reorder(store, &group_ids)?;
                groups_response(store)
            }
            Command::SetProjectGroupCollapsed {
                group_id,
                collapsed,
            } => {
                crate::groups::set_collapsed(store, &group_id, collapsed)?;
                groups_response(store)
            }
            Command::DeleteProjectGroup { group_id } => {
                crate::groups::delete(shared, &group_id)?;
                groups_response(store)
            }
            Command::MoveSessionToGroup {
                session_id,
                group_id,
            } => {
                crate::groups::move_session(shared, &session_id, group_id)?;
                groups_response(store)
            }
            Command::SetSessionRoots { session_id, roots } => {
                self.session(&session_id)?.set_extra_roots(roots)?;
                Ok(ResponseData::Ok)
            }
            Command::ReadMedia { session_id, path, offset, length } => {
                let session = self.session(&session_id)?;
                let root = std::path::PathBuf::from(&session.info().project_path);
                let canonical = root.join(&path).canonicalize().map_err(|e| e.to_string())?;
                if crate::tools::is_secret_name(&path)
                    || crate::tools::is_secret_name(&canonical.to_string_lossy())
                    || crate::tools::is_sensitive(&root, &root.join(&path)) {
                    return Err("Secret and repository metadata files cannot be read as media.".into());
                }
                let project = root.canonicalize().ok();
                let in_project = project.is_some_and(|dir| canonical.starts_with(dir));
                let attachment = crate::attachments::folder(&shared.data_dir, &session_id).canonicalize().ok();
                let attached = attachment.is_some_and(|dir| canonical.starts_with(dir));
                let (_, _, messages) = store.load_session(&session_id)?.ok_or("Session not found")?;
                let shown = messages.iter().filter_map(|m| m.tool_result.as_ref()).any(|result| {
                    serde_json::to_value(result).is_ok_and(|v| crate::media::references(&v, &path))
                });
                if !attached && !shown && !in_project { return Err("This media is not attached to the session or inside its project.".into()); }
                crate::media::chunk(&canonical, offset, length)
            }
            Command::ReadImage { session_id, path } => {
                let session = self.session(&session_id)?;
                let file = std::path::Path::new(&path);
                let attachment = crate::attachments::folder(&shared.data_dir, &session_id).canonicalize().ok();
                let canonical = file.canonicalize().map_err(|e| e.to_string())?;
                let in_attachments = attachment.is_some_and(|dir| canonical.starts_with(dir));
                let review_dir = shared.data_dir.join("app").join(&session_id).canonicalize().ok();
                let in_browser_review = review_dir.is_some_and(|dir| canonical.parent() == Some(dir.as_path()))
                    && canonical.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("browser-review-"))
                    && canonical.extension().and_then(|ext| ext.to_str()) == Some("png");
                if !in_attachments && !in_browser_review {
                    let (_, _, messages) = store.load_session(&session_id)?.ok_or("Session not found")?;
                    let shown = messages.iter().filter_map(|m| m.tool_result.as_ref()).any(|result| {
                        serde_json::to_value(result).is_ok_and(|value| crate::media::references(&value, &path))
                    });
                    if !shown { return Err("This picture is not attached to the session.".into()); }
                }
                let _ = session;
                let data_url = tokio::task::spawn_blocking(move || crate::media::data_url(&canonical))
                    .await.map_err(|e| e.to_string())??;
                Ok(ResponseData::ImageData { data_url })
            }
            Command::SaveAttachment {
                session_id,
                name,
                data,
            } => {
                self.session(&session_id)?;
                let dir = shared.data_dir.clone();
                let path = tokio::task::spawn_blocking(move || crate::attachments::save(&dir, &session_id, &name, &data))
                    .await.map_err(|e| e.to_string())??;
                Ok(ResponseData::Attachment {
                    path: path.display().to_string(),
                })
            }
            Command::SetSessionStyle { session_id, style } => {
                self.session(&session_id)?.set_style(style);
                Ok(ResponseData::Ok)
            }
            Command::GetWebSettings => Ok(ResponseData::WebSettings {
                web: crate::web::status(shared),
            }),
            Command::SetWebSettings {
                settings,
                brave_key,
                tavily_key,
            } => {
                crate::web::save(shared, &settings, brave_key, tavily_key)?;
                Ok(ResponseData::WebSettings {
                    web: crate::web::status(shared),
                })
            }
            Command::GetToolCallModes => Ok(ResponseData::ToolCallModes {
                modes: crate::agent::text_tools::modes(store),
            }),
            Command::SetToolCallMode {
                provider_id,
                model,
                mode,
            } => {
                crate::agent::text_tools::set_mode(store, &provider_id, model.as_deref(), mode)?;
                Ok(ResponseData::ToolCallModes {
                    modes: crate::agent::text_tools::modes(store),
                })
            }
            Command::SetSessionAutoContinue {
                session_id,
                auto_continue,
            } => {
                self.session(&session_id)?.set_auto_continue(auto_continue);
                Ok(ResponseData::Ok)
            }
            Command::CreateSchedule { schedule } => {
                schedule::check_event(&schedule).await?;
                let origin = self.schedule_origin(&schedule)?;
                let created = {
                    let _guard = lock(&shared.schedules_lock);
                    schedule::create(store, schedule, "user", shared.clock.now_ms(), origin)?
                };
                let _ = shared.events.send((
                    created.session_id.clone(),
                    Event::ScheduleUpdated {
                        schedule: created.clone(),
                    },
                ));
                shared.schedules_changed.notify_one();
                shared.events_watch.changed.notify_one();
                Ok(ResponseData::Schedule { schedule: created })
            }
            Command::UpdateSchedule {
                schedule_id,
                schedule,
            } => {
                schedule::check_event(&schedule).await?;
                let origin = self.schedule_origin(&schedule)?;
                let changed = {
                    let _guard = lock(&shared.schedules_lock);
                    schedule::update(
                        store,
                        &schedule_id,
                        schedule,
                        shared.clock.now_ms(),
                        origin,
                    )?
                };
                let _ = shared.events.send((
                    changed.session_id.clone(),
                    Event::ScheduleUpdated {
                        schedule: changed.clone(),
                    },
                ));
                shared.schedules_changed.notify_one();
                shared.events_watch.changed.notify_one();
                Ok(ResponseData::Schedule { schedule: changed })
            }
            Command::SetSchedulePaused {
                schedule_id,
                paused,
            } => {
                let changed = {
                    let _guard = lock(&shared.schedules_lock);
                    schedule::set_paused(store, &schedule_id, paused)?
                };
                let _ = shared.events.send((
                    changed.session_id.clone(),
                    Event::ScheduleUpdated {
                        schedule: changed.clone(),
                    },
                ));
                shared.schedules_changed.notify_one();
                shared.events_watch.changed.notify_one();
                Ok(ResponseData::Schedule { schedule: changed })
            }
            Command::RunScheduleNow { schedule_id } => {
                schedule::run_now(shared, &schedule_id)?;
                Ok(ResponseData::Ok)
            }
            Command::GetScheduleHook { schedule_id, renew } => Ok(ResponseData::ScheduleHook {
                hook: crate::events::hook(shared, &schedule_id, renew)?,
            }),
            Command::RenameSession { session_id, title } => {
                self.session(&session_id)?.rename(title)?;
                Ok(ResponseData::Ok)
            }
            Command::ListSchedules { session_id } => Ok(ResponseData::Schedules {
                schedules: schedule::load(store)
                    .into_iter()
                    .filter(|s| session_id.as_ref().is_none_or(|id| *id == s.session_id))
                    .collect(),
            }),
            Command::CancelSchedule { schedule_id } => {
                let removed = {
                    let _guard = lock(&shared.schedules_lock);
                    let removed = schedule::cancel(store, &schedule_id)?;
                    crate::events::dropped(shared, &removed);
                    removed
                };
                shared.events_watch.changed.notify_one();
                let _ = shared.events.send((
                    removed.session_id,
                    Event::ScheduleRemoved { schedule_id },
                ));
                shared.schedules_changed.notify_one();
                Ok(ResponseData::Ok)
            }
            Command::SetModel {
                session_id,
                provider_id,
                model,
            } => self.set_model(session_id, provider_id, model, true).await,
            Command::GetSystemPrompt { session_id } => Ok(ResponseData::SystemPrompt {
                prompt: self.session(&session_id)?.system_prompt()?,
            }),
            Command::SetBasePrompt { text } => {
                store.set_setting(BASE_PROMPT, text.as_deref())?;
                Ok(ResponseData::Ok)
            }
            Command::GetLastRequest { session_id } => Ok(ResponseData::LastRequest {
                request: self.session(&session_id)?.last_request(),
            }),
            Command::GetTelemetry => Ok(ResponseData::Telemetry {
                telemetry: shared.telemetry.status(store),
            }),
            Command::SetTelemetryConsent { consent } => {
                shared.telemetry.set_consent(store, consent)?;
                Ok(ResponseData::Telemetry {
                    telemetry: shared.telemetry.status(store),
                })
            }
            Command::ResetTelemetryId => {
                shared.telemetry.reset_id()?;
                Ok(ResponseData::Telemetry {
                    telemetry: shared.telemetry.status(store),
                })
            }
            Command::GetTelemetrySchema => Ok(ResponseData::TelemetrySchema {
                schema: telemetry::SCHEMA.to_string(),
            }),
            Command::GetTelemetrySent => Ok(ResponseData::TelemetrySent {
                sent: shared.telemetry.sent(),
            }),
            Command::RecordTelemetryEvent { name, props } => {
                // Anything the schema does not list for the UI is dropped without a word.
                if let Some(event) = telemetry::Event::from_ui(&name, &props) {
                    shared.telemetry.record(event);
                }
                Ok(ResponseData::Ok)
            }
            Command::SetTelemetryContext { context } => {
                shared.telemetry.set_context(store, context)?;
                Ok(ResponseData::Ok)
            }
            Command::SetTelemetryPast { send } => {
                if send && !shared.telemetry.is_on() {
                    return Err("Usage data is off: there is nothing to send the summary with.".into());
                }
                // Once sent, it stays sent: the server takes it once per install.
                if telemetry::past(store) != henia_protocol::TelemetryPast::Sent {
                    store.set_setting(telemetry::PAST, send.then_some("wanted"))?;
                }
                Ok(ResponseData::Telemetry {
                    telemetry: shared.telemetry.status(store),
                })
            }
            Command::GetTelemetryPast => Ok(ResponseData::TelemetryPast {
                body: crate::support::past_body(shared),
            }),
            Command::PrepareSupportDiagnostics { space_id } => Ok(ResponseData::SupportDiagnostics {
                preview: crate::support_diagnostics::prepare(shared, space_id).await?,
            }),
            Command::GetSpaceRuntimeUpdate { space_id } => {
                crate::spaces::profile(store,&space_id)?;
                Ok(ResponseData::SpaceRuntimeUpdate {update:shared.office_updates.get(&space_id)})
            },
            Command::CheckSpaceRuntimeUpdate { space_id } => Ok(ResponseData::SpaceRuntimeUpdate {
                update:crate::office_update::start(shared,&space_id)?,
            }),
            Command::SendSupport { request } => Ok(ResponseData::Support {
                outcome: crate::support::send(shared, request).await,
            }),
            Command::SetMemoryPrompt { text } => {
                crate::memory::set_prompt(shared, text.as_deref())?;
                Ok(ResponseData::Ok)
            }
            Command::SetMemoryInPrompt { enabled } => {
                crate::memory::set_in_prompt(shared, enabled)?;
                Ok(ResponseData::Ok)
            }
            Command::GetMemory => Ok(ResponseData::Memory {
                memory: crate::memory::status(shared),
            }),
            Command::EnableMemory => Ok(ResponseData::Memory {
                memory: crate::memory::enable(shared).await?,
            }),
            Command::DisableMemory => Ok(ResponseData::Memory {
                memory: crate::memory::disable(shared).await?,
            }),
            Command::ReconnectMemory => Ok(ResponseData::Memory {
                memory: crate::memory::reconnect(shared).await?,
            }),
            Command::SearchSessions { query } => {
                let shared = shared.clone();
                tokio::task::spawn_blocking(move || {
                    Ok(ResponseData::SearchResults {
                        hits: shared.store.search(&query)?,
                        indexing: shared.store.indexing(),
                    })
                })
                .await
                .map_err(|e| e.to_string())?
            }
            Command::EditMessage {
                session_id,
                message_id,
                text,
            } => {
                self.session(&session_id)?.edit_message(&message_id, text)?;
                Ok(ResponseData::Ok)
            }
            Command::RetryMessage {
                session_id,
                message_id,
            } => {
                self.session(&session_id)?.retry(&message_id)?;
                Ok(ResponseData::Ok)
            }
            Command::SwitchBranch {
                session_id,
                anchor,
                index,
            } => {
                let session = self.session(&session_id)?;
                session.switch_branch(&anchor, index as usize)?;
                Ok(ResponseData::Session {
                    session: Box::new(session.snapshot()),
                })
            }
            Command::GetBranches { session_id } => Ok(ResponseData::Branches {
                forks: self.session(&session_id)?.branches()?,
            }),
            Command::GetRewindPreview {
                session_id,
                message_id,
            } => Ok(ResponseData::RewindPreview {
                preview: self.session(&session_id)?.rewind_preview(&message_id)?,
            }),
            Command::Rewind {
                session_id,
                message_id,
                mode,
                force,
            } => {
                let (files, text) = self
                    .session(&session_id)?
                    .rewind(&message_id, mode, force)?;
                Ok(ResponseData::Rewound { files, text })
            }
            Command::ListProcesses => Ok(ResponseData::Processes {
                processes: blocking(crate::process::list).await,
                system_load: Some(shared.pool.snapshot()),
            }),
            Command::CleanSessionFootprint { session_id } => {
                let ids = crate::footprint::family(shared, &session_id);
                crate::footprint::clean(shared, ids).await;
                Ok(ResponseData::Processes {
                    processes: blocking(crate::process::list).await,
                    system_load: None,
                })
            }
            Command::StopProcess { pid } => {
                tokio::task::spawn_blocking(move || crate::process::stop(pid))
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(ResponseData::Processes {
                    processes: blocking(crate::process::list).await,
                    system_load: Some(shared.pool.snapshot()),
                })
            }
            Command::ListOrphanProcesses => {
                let dir = shared.data_dir.clone();
                Ok(ResponseData::OrphanProcesses {
                    processes: blocking(move || crate::process::orphans(&dir)).await,
                })
            }
            Command::StopOrphanProcesses => {
                let dir = shared.data_dir.clone();
                Ok(ResponseData::OrphanProcesses {
                    processes: tokio::task::spawn_blocking(move || crate::process::stop_orphans(&dir))
                        .await
                        .map_err(|e| e.to_string())??,
                })
            }
            command @ (Command::ListWorkspaces { .. }
            | Command::GetWorkspaceDiff { .. }
            | Command::ApplyWorkspace { .. }
            | Command::DeleteWorkspace { .. }
            | Command::ListOrphanWorkspaces
            | Command::CleanOrphanWorkspaces
            | Command::GetWorkspaceSizes
            | Command::CleanWorkspaceBuild { .. }
            | Command::StartAttempts { .. }
            | Command::ListAttempts { .. }
            | Command::ApplyAttempt { .. }
            | Command::ReviseAttempt { .. }
            | Command::DiscardAttempts { .. }
            | Command::CreateIsolatedSubsession { .. }) => {
                crate::attempts::run(shared, command).await
            }
            command @ (Command::GetSubagentQueue
            | Command::GetEngineSettings
            | Command::SetEngineSettings { .. }
            | Command::ListEngineTargets { .. }
            | Command::ContinueOn { .. }
            | Command::ReturnToEngine { .. }
            | Command::GetRoles { .. }
            | Command::SetRoles { .. }
            | Command::GetLimitsPanel
            | Command::EstimateCost { .. }
            | Command::StartCompare { .. }
            | Command::ListCompares
            | Command::PickCompare { .. }
            | Command::StartResearch { .. }) => crate::engines::run(shared, command).await,
            command @ (Command::StartAgentSignIn { .. }
            | Command::SendAgentSignInCode { .. }
            | Command::CancelAgentSignIn { .. }) => crate::agent_signin::run(shared, command).await,
            command @ (Command::ListMergeQueue { .. }
            | Command::QueueMerge { .. }
            | Command::RetryMerge { .. }
            | Command::RemoveMerge { .. }
            | Command::ResolveMerge { .. }
            | Command::SetAutoMerge { .. }) => crate::merge_queue::run(shared, command).await,
            command @ (Command::GetBudget { .. }
            | Command::GetBudgetPolicy { .. }
            | Command::SetBudgetPolicy { .. }) => crate::budget::run(shared, command).await,
            command @ (Command::PreviewDeleteSession { .. }
            | Command::DeleteSession { .. }
            | Command::UndoDeleteSession { .. }
            | Command::ArchiveSession { .. }
            | Command::UnarchiveSession { .. }) => crate::deletion::run(shared, command).await,
            Command::GetHardware => Ok(ResponseData::Hardware {
                hardware: crate::hardware::status(),
            }),
            Command::ListSerialPorts => Ok(ResponseData::SerialPorts {
                ports: tokio::task::spawn_blocking(crate::serial::list)
                    .await
                    .map_err(|e| e.to_string())?,
            }),
            Command::OpenSerial { port, baud } => {
                tokio::task::spawn_blocking(move || crate::serial::open(&port, baud, None))
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(ResponseData::Hardware {
                    hardware: crate::hardware::status(),
                })
            }
            Command::CloseSerial { port } => {
                crate::serial::close(&port);
                Ok(ResponseData::Hardware {
                    hardware: crate::hardware::status(),
                })
            }
            Command::WriteSerial {
                port,
                text,
                ending,
                hex,
            } => {
                let open = crate::serial::get(&port).ok_or(format!("{port} is not open."))?;
                let bytes = crate::serial::encode(&text, ending, hex)?;
                tokio::task::spawn_blocking(move || open.write(&bytes))
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(ResponseData::Ok)
            }
            Command::SerialHistory { port } => Ok(ResponseData::SerialLines {
                lines: crate::serial::get(&port)
                    .map(|p| p.last(2_000))
                    .unwrap_or_default(),
                port,
            }),
            Command::StopAllHardware => {
                crate::hardware::stop_all();
                Ok(ResponseData::Hardware {
                    hardware: crate::hardware::status(),
                })
            }
            command @ (Command::GetQuality { .. }
            | Command::SaveQuality { .. }
            | Command::TrustVerifyFile { .. }
            | Command::AcceptVisual { .. }
            | Command::GetAppLogs { .. }
            | Command::GetBoard { .. }
            | Command::ReleaseBoardClaim { .. }) => crate::quality::run(shared, command).await,
            command @ (Command::GetPullRequest { .. }
            | Command::PreparePullRequest { .. }
            | Command::SendPullRequest { .. }
            | Command::FixPullRequest { .. }) => crate::pull_request::run(shared, command).await,
        }
    }

    fn save_provider(&self, input: ProviderInput) -> Result<ProviderInfo, String> {
        let base_url = input.base_url.trim().trim_end_matches('/').to_string();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err("The base URL must start with http:// or https://.".into());
        }
        let record = ProviderRecord {
            id: input.id.unwrap_or_else(new_id),
            name: input.name.trim().to_string(),
            kind: input.kind,
            base_url,
            role: input.role,
        };
        self.shared.store.save_provider(&record)?;
        if let Some(key) = input.api_key {
            let key = key.trim();
            self.shared
                .secrets
                .set(&record.id, (!key.is_empty()).then_some(key))?;
        }
        Ok(self.shared.provider_info(record))
    }
}

/// The feature a command uses, for usage data. Counted only when the command succeeds.
/// Runs slow system calls (reading all processes) off the async threads.
async fn blocking<T: Send + Default + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.unwrap_or_default()
}

fn groups_response(store: &crate::store::Store) -> Result<ResponseData, String> {
    Ok(ResponseData::ProjectGroups {
        groups: crate::groups::list(store)?,
    })
}

fn feature_of(command: &Command) -> Option<telemetry::Feature> {
    use telemetry::Feature as F;
    Some(match command {
        Command::SendMessage {
            delivery: Some(Delivery::Now),
            ..
        }
        | Command::SendNow { .. } => F::SendNow,
        Command::PromoteSubagent { .. } => F::PromoteSubagent,
        Command::CreateSchedule { .. } => F::Schedule,
        Command::ContinueNow { .. } => F::LimitResumeNow,
        Command::SetModel { .. } => F::SwitchModel,
        Command::StartBrowser => F::Browser,
        Command::SetBrowserControl {
            control: henia_protocol::BrowserControl::Human,
        } => F::BrowserTakeOver,
        Command::SetComputerUse { enabled: true } => F::ComputerUse,
        Command::SetNetworkSettings { settings } if settings.enabled => F::RemoteAccess,
        Command::StartPairing => F::PairDevice,
        Command::SaveMcpServer { server } if server.id.is_none() => F::McpAdd,
        Command::McpLogin { .. } => F::McpSignIn,
        Command::SetSkillEnabled { .. } => F::SkillToggle,
        Command::ApplyImport { .. } => F::Import,
        Command::EnableMemory => F::MemoryConnect,
        Command::DisableMemory => F::MemoryDisconnect,
        Command::SetBasePrompt { .. } | Command::SetMemoryPrompt { .. } => F::PromptEdit,
        Command::GetLastRequest { .. } => F::RawRequestView,
        Command::DeletePermissionRule { .. } => F::RulesEdit,
        _ => return None,
    })
}

fn catalog_key(provider_id: &str) -> String {
    format!("catalog:{provider_id}")
}

#[cfg(test)]
mod diagnostics_ownership_tests {
    use super::*;

    #[test]
    fn injected_and_shared_apps_do_not_own_the_native_logger() {
        let temp = tempfile::tempdir().unwrap();
        let data = DataDir {
            path: temp.path().to_owned(),
            portable: true,
        };
        let owner = crate::diagnostics::DiagnosticsOwner::open(&data.path);
        let diagnostics = owner.handle();
        let app = App::open_with_diagnostics(&data, &|_| {}, diagnostics.clone()).unwrap();
        assert!(lock(&app.diagnostics_owner).is_none());
        let child = App::from_shared(app.shared());
        assert!(lock(&child.diagnostics_owner).is_none());
        drop(child);
        drop(app);
        assert!(diagnostics.is_enabled());
        diagnostics.record("native", "ready", "state", Some("ok"));
        assert!(owner.shutdown(Duration::from_secs(2)));
    }

    #[test]
    fn default_app_owns_a_logger_and_shared_clone_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let data = DataDir {
            path: temp.path().to_owned(),
            portable: true,
        };
        let app = App::open(&data).unwrap();
        let child = App::from_shared(app.shared());
        assert!(lock(&child.diagnostics_owner).is_none());
        let owner = lock(&app.diagnostics_owner).take().unwrap();
        assert!(owner.shutdown(Duration::from_secs(2)));
    }
}
