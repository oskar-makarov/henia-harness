//! Messages exchanged between a Henia client and the core over WebSocket (JSON).
//!
//! The client sends [`ClientMessage`], the core answers every command with one
//! [`ServerMessage::Response`] and pushes [`ServerMessage::Event`] as sessions progress.
//! TypeScript bindings are generated into `bindings/` by `cargo test -p henia-protocol`.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
mod spaces;
pub use spaces::{
    Space, SpaceEngine, SpacePolicy, SpaceProject, SpaceSession, SpaceSessionEvent, SshAction,
    SshCheck, SshProblem, SshRemoval, SshServer,
};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ClientMessage {
    /// Chosen by the client, echoed in the response.
    pub id: u32,
    pub command: Command,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type")]
pub enum Command {
    /// Continue a native CLI transcript in an independent ACP fork.
    OpenExternalSession {
        project_path: String,
        agent_id: String,
        external_id: String,
        title: String,
    },
    /// User-defined execution environments, separate from isolated project copies.
    ListSpaces,
    SpaceFiles {
        space_id: String,
        project_path: String,
        path: String,
        read: bool,
    },
    /// Manual editing of workspace files on the Office bridge (scope 2, desktop only).
    /// `action` is `list`, `read`, `write` or `mkdir`. File text and its hash are never logged.
    SpaceEdit {
        space_id: String,
        project_path: String,
        action: String,
        path: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        data: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        expected_hash: Option<String>,
        #[serde(default)]
        create: bool,
    },
    ConnectSpaceRuntime {
        space_id: String,
        url: String,
        token: String,
        /// The owner agreed to stop the module that is running now, so a prepared update can be installed.
        #[serde(default)]
        #[ts(optional, as = "Option<bool>")]
        restart: bool,
    },
    OpenSpaceRuntime {
        space_id: String,
        connection_id: String,
    },
    CloseSpaceRuntime {
        space_id: String,
        connection_id: String,
    },
    SpaceCoreSend {
        space_id: String,
        connection_id: String,
        data: String,
    },
    /// The hosts named in the user's ssh settings.
    ListSshHosts,
    /// Looks at a server through the user's own `ssh`. Changes nothing there.
    CheckSshHost {
        host: String,
    },
    /// Henia on the server of a space with the adapter `ssh`.
    SshServer {
        space_id: String,
        action: SshAction,
    },
    SaveSpace {
        space: Space,
    },
    DeleteSpace {
        space_id: String,
    },
    OpenSpace {
        space_id: String,
    },
    CloseSpace {
        space_id: String,
    },
    RefreshSpace {
        space_id: String,
    },
    RefreshSpaceProjects {
        space_id: String,
    },
    SpaceInput {
        space_id: String,
        input: BrowserInput,
    },
    SetSpaceViewport {
        space_id: String,
        width: u32,
        height: u32,
    },
    ListSpaceSessions {
        space_id: String,
    },
    OpenSpaceTerminal {
        space_id: String,
        project_id: String,
    },
    WriteSpaceTerminal {
        space_id: String,
        project_id: String,
        data: String,
    },
    ResizeSpaceTerminal {
        space_id: String,
        project_id: String,
        cols: u32,
        rows: u32,
    },
    GetSpaceSessionEvents {
        space_id: String,
        remote_id: String,
        #[ts(type = "number")]
        after: u64,
    },
    ListSessions,
    /// `agent_id` runs the session on an external agent (see `DetectAgents`) instead of
    /// Henia's own loop.
    CreateSession {
        project_path: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        agent_id: Option<String>,
        /// Creates a subsession of this session. Its permissions are never wider than the
        /// parent's, and `target` (or the subsession default) picks its engine and model.
        #[serde(default)]
        #[ts(optional = nullable)]
        parent_id: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        target: Option<RunTarget>,
        /// The project group the new session starts in. A subsession is always in its
        /// parent's group, whatever this says.
        #[serde(default)]
        #[ts(optional = nullable)]
        group_id: Option<String>,
    },
    GetSessionPage {
        session_id: String,
        #[serde(default)]
        cursor: Option<String>,
    },
    GetSessionContent {
        session_id: String,
        revision: String,
        content_id: String,
        #[ts(type = "number")]
        offset: u64,
    },
    GetSession {
        session_id: String,
    },
    /// Starts a turn, or queues the text if a turn is running.
    /// `delivery` says when a message sent during a turn reaches the model, see [`Delivery`].
    SendMessage {
        session_id: String,
        text: String,
        /// `None` means `queue`.
        #[serde(default)]
        #[ts(optional = nullable)]
        delivery: Option<Delivery>,
    },
    /// Delivers a queued message as soon as possible, together with the messages queued
    /// before it. Those queued after it keep waiting.
    SendNow {
        session_id: String,
        queue_id: String,
    },
    /// Read the app currently open for this session and its saved review draft.
    CaptureReview {
        session_id: String,
    },
    /// Use the existing Eyes action path from the local desktop review panel. The action
    /// `second_opinion` with a `SecondOpinion` as `args` has another engine review the
    /// change of a finished turn; it answers as soon as the review has started.
    ReviewAction {
        session_id: String,
        action: String,
        #[ts(type = "Record<string, unknown>")]
        args: serde_json::Value,
    },
    AddReviewComment {
        session_id: String,
        comment: ReviewComment,
    },
    RemoveReviewComment {
        session_id: String,
        comment_id: String,
    },
    ResolveReviewComment {
        session_id: String,
        comment_id: String,
        resolved: bool,
    },
    SubmitReview {
        session_id: String,
    },
    /// Turns a subagent into a subsession that stays in the session list.
    PromoteSubagent {
        session_id: String,
    },
    /// The engine and model rules for subsessions and subagents. `project_path` reads the
    /// project's own rules, falling back to the global ones.
    GetDelegationSettings {
        project_path: Option<String>,
    },
    /// `project_path` stores rules for one project, `None` the global ones.
    SetDelegationSettings {
        project_path: Option<String>,
        settings: DelegationSettings,
    },
    /// The isolation of commands: the project's own settings or, without them, the global
    /// ones, and what this computer can do.
    GetSandbox {
        project_path: Option<String>,
    },
    /// `project_path` stores settings for one project, `None` the global ones. Without
    /// `settings` the project follows the global ones again.
    SetSandbox {
        project_path: Option<String>,
        settings: Option<SandboxSettings>,
    },
    /// Built-in and user-defined subagent types.
    ListAgentTypes,
    SaveAgentType {
        agent_type: AgentType,
    },
    /// Spending and token use. With `session_id` the report covers that session and its
    /// subsessions and subagents, otherwise everything.
    GetUsage {
        session_id: Option<String>,
    },
    /// Balances and rate limits as last reported by providers, and what agents report.
    GetLimits,
    /// A short, cheap overview for a tray menu: spending today and this month, and how
    /// many sessions are working or waiting.
    GetUsageSummary,
    /// The "always allow" rules: command prefixes, `mcp:<server>:<tool>` and
    /// `tool:<name>`, for one project or, without a path, for all.
    ListPermissionRules {
        project_path: Option<String>,
    },
    DeletePermissionRule {
        project_path: String,
        rule: String,
    },
    /// Versions and where things are: the core, the protocol, the data folder, portable
    /// mode and the agent programs found on this computer.
    GetAppInfo,
    /// Computer Use: the agent sees the screen and uses the mouse and keyboard. Windows
    /// only, experimental, off by default.
    GetComputerUse,
    SetComputerUse {
        enabled: bool,
    },
    /// The embedded browser: Chrome or Edge as installed, or a Chromium Henia downloads
    /// only on `DownloadBrowser`.
    GetBrowser,
    StartBrowser,
    SetBrowserViewport {
        width: u32,
        height: u32,
    },
    CaptureBrowserReview {
        session_id: String,
    },
    StopBrowser,
    /// Downloads Chromium into the data folder. Only on the user's explicit action.
    DownloadBrowser,
    /// Who drives: the agent, or the user (then the agent's browser tools refuse).
    SetBrowserControl {
        control: BrowserControl,
    },
    /// The user's own navigation, clicks and typing from the frame shown in the UI.
    BrowserInput {
        input: BrowserInput,
    },
    /// Sites the user has allowed or refused for the agent.
    ListBrowserSites,
    ForgetBrowserSite {
        origin: String,
    },
    /// The computer's theme and backgrounds, so a paired phone looks the same. A phone may
    /// only read them.
    GetLook,
    SetLook {
        look: Look,
    },
    /// Access from a phone over the local network. Off by default. Only clients on this
    /// computer may use these and other commands that change settings.
    GetNetworkSettings,
    SetNetworkSettings {
        settings: NetworkSettings,
    },
    /// A one-time code, and an address with it for a QR code, that a phone exchanges for
    /// its own token.
    StartPairing,
    ListDevices,
    RevokeDevice {
        device_id: String,
    },
    /// Remote access through a relay (app.henia.site unless set otherwise). Off by default.
    /// Only clients on this computer may use these.
    GetRemote,
    SetRemote {
        settings: RemoteSettings,
    },
    /// A one-time link with the computer's key and a secret, for a QR code.
    StartRemotePairing,
    RevokeRemoteDevice {
        device_id: String,
    },
    /// A paired phone registers its passkey-derived recovery identity for the same device.
    SetRemoteRecoveryKey {
        device_id: String,
        public_key: String,
    },
    /// A phone that restored access with a passkey gets its own device: the restored identity
    /// is shared with the phone that saved it, so removing one would end both.
    ForkRemoteDevice {
        device_id: String,
        public_key: String,
        name: String,
    },
    /// Turns remote access off and deletes the computer's keys, its paired phones and what
    /// the relay keeps about it.
    ForgetRemote,
    /// The default image generation model, used by the `generate_image` tool.
    GetGenerationSettings,
    SetGenerationSettings {
        settings: GenerationSettings,
    },
    /// The judge model of the `auto` permission mode.
    GetAutoSettings,
    SetAutoSettings {
        settings: AutoSettings,
    },
    /// Ends a limit wait now and continues the paused turn.
    ContinueNow {
        session_id: String,
    },
    /// Ends a limit wait without continuing: the turn ends as stopped.
    CancelWait {
        session_id: String,
    },
    GetLimitSettings,
    SetLimitSettings {
        settings: LimitSettings,
    },
    /// `None` follows the global setting.
    SetSessionAutoContinue {
        session_id: String,
        auto_continue: Option<bool>,
    },
    /// A prompt put into the session's queue later, once or repeatedly. It runs only when
    /// the session is not busy.
    CreateSchedule {
        schedule: NewSchedule,
    },
    /// `None` lists the schedules of all sessions.
    ListSchedules {
        session_id: Option<String>,
    },
    CancelSchedule {
        schedule_id: String,
    },
    /// Changes what a task does and when. Its runs so far and their history stay.
    UpdateSchedule {
        schedule_id: String,
        schedule: NewSchedule,
    },
    /// A paused task does not run until it is resumed; a run missed meanwhile runs once.
    SetSchedulePaused {
        schedule_id: String,
        paused: bool,
    },
    /// Runs the task now, whatever its next time. That time stays as it was.
    RunScheduleNow {
        schedule_id: String,
    },
    /// The address and the secret of a task that a local webhook starts. `renew` makes a
    /// new secret: the old one stops working at once.
    GetScheduleHook {
        schedule_id: String,
        renew: bool,
    },
    /// The user's own title for the session. From then on no title made from the
    /// conversation replaces it.
    RenameSession {
        session_id: String,
        title: String,
    },
    /// MCP servers whose tools, resources and prompts Henia's own engine can use.
    ListMcpServers,
    /// Adds a server (`id: None`) or changes one, then connects it if enabled.
    SaveMcpServer {
        server: McpServerInput,
    },
    DeleteMcpServer {
        server_id: String,
    },
    ReconnectMcpServer {
        server_id: String,
    },
    ListMcpTools {
        server_id: String,
    },
    ListMcpResources {
        server_id: String,
    },
    /// The text of a resource, to put into a message.
    ReadMcpResource {
        server_id: String,
        uri: String,
    },
    ListMcpPrompts {
        server_id: String,
    },
    /// A prompt filled in with its arguments, to put into a message.
    GetMcpPrompt {
        server_id: String,
        name: String,
        arguments: Vec<(String, String)>,
    },
    /// Starts signing in to a server that uses OAuth. The answer has the address to open;
    /// Henia also opens it in the system browser. The server is updated when it is done.
    McpLogin {
        server_id: String,
    },
    McpLogout {
        server_id: String,
    },
    /// The icon of a remote server: the favicon of its own domain, fetched once and kept.
    /// Never asked for local or private addresses.
    McpServerIcon {
        server_id: String,
    },
    CancelQueued {
        session_id: String,
        queue_id: String,
    },
    Stop {
        session_id: String,
    },
    ResolvePermission {
        session_id: String,
        request_id: String,
        decision: PermissionDecision,
    },
    /// The owner's answer to a question of `ask_owner`. `answer: None` skips it.
    AnswerQuestion {
        session_id: String,
        question_id: String,
        answer: Option<String>,
    },
    /// The public key a phone subscribes to push notifications with.
    GetPushKey,
    /// Where to wake this phone; `None` turns its notifications off. Taken only from a
    /// phone of remote access, for its own device.
    SetPushSubscription {
        endpoint: Option<String>,
    },
    SetPermissionMode {
        session_id: String,
        mode: PermissionMode,
    },
    ListProviders,
    SaveProvider {
        provider: ProviderInput,
    },
    TestProvider {
        provider_id: String,
    },
    /// Ready-made settings for known providers.
    ListProviderPresets,
    /// The enabled models of the provider. Loads the list from the provider the first time.
    ListModels {
        provider_id: String,
    },
    /// The stored model list with enabled flags, without asking the provider.
    GetModelCatalog {
        provider_id: String,
    },
    /// Loads the model list from the provider again, keeping the user's choice.
    RefreshModels {
        provider_id: String,
    },
    /// Enables or disables the listed models, or all of them when `models` is `None`.
    SetModelsEnabled {
        provider_id: String,
        models: Option<Vec<String>>,
        enabled: bool,
    },
    /// Models the session can switch to: the enabled models of its provider, or the
    /// models an external agent reports.
    ListSessionModels {
        session_id: String,
    },
    /// For an external agent `provider_id` is ignored and the agent's model option is set.
    SetModel {
        session_id: String,
        provider_id: String,
        model: String,
    },
    /// Sets one of the options an external agent reports (model, mode, reasoning level).
    SetAgentOption {
        session_id: String,
        option_id: String,
        value: String,
    },
    /// Agent CLIs found on this machine, the custom agents and the installed adapters.
    DetectAgents,
    /// Adds or replaces an agent started by a command of the user's choice.
    SaveCustomAgent {
        agent: CustomAgent,
    },
    /// The catalog of the official ACP registry. `refresh` downloads it again,
    /// otherwise the cached copy is returned (empty if there is none).
    GetAgentRegistry {
        refresh: bool,
    },
    /// Installs an agent or adapter from the registry into Henia's data folder by running
    /// `RegistryAgent::install_command`. Only on an explicit user action.
    InstallAgent {
        agent_id: String,
    },
    /// What installed agent CLIs keep that could be imported later: skills, MCP servers,
    /// instruction files. Read only, secret values are never returned.
    ImportInventory {
        project_path: Option<String>,
    },
    /// Brings over what the user picked from `ImportInventory`. Secret values of MCP servers
    /// are copied only with `with_secrets`, and only into Henia's secret store.
    ApplyImport {
        choices: Vec<ImportChoice>,
        with_secrets: bool,
    },
    /// Skills from Henia's folder, the project and imports. Only their index (name and
    /// description) is in the system prompt; the model loads one with `load_skill`.
    ListSkills {
        project_path: Option<String>,
    },
    SetSkillEnabled {
        skill_id: String,
        enabled: bool,
    },
    GetSystemPrompt {
        session_id: String,
    },
    /// `None` restores the built-in base prompt.
    SetBasePrompt {
        text: Option<String>,
    },
    GetLastRequest {
        session_id: String,
    },
    /// Usage data, shared only when the user agreed. See `telemetry/schema.json`.
    GetTelemetry,
    /// `on` makes a new random install id, `off` deletes the id, the queue and the log of
    /// what was sent.
    SetTelemetryConsent {
        consent: TelemetryConsent,
    },
    /// A new install id. The old one is deleted with the queue and the log.
    ResetTelemetryId,
    /// `telemetry/schema.json` as it is built into this core, to show word for word.
    GetTelemetrySchema,
    /// Events waiting to be sent and the last batches sent, exactly as they went out.
    GetTelemetrySent,
    /// An event the UI saw, such as an onboarding step. Only names and values listed in
    /// the schema for UI events are kept; anything else is dropped without an error.
    RecordTelemetryEvent {
        name: String,
        props: Vec<(String, TelemetryValue)>,
    },
    /// What only the UI knows and the envelope or the daily summary need.
    SetTelemetryContext {
        context: TelemetryContext,
    },
    /// Whether a summary of past usage goes out once, after the first batch the server
    /// takes. Cleared by a no.
    SetTelemetryPast {
        send: bool,
    },
    /// The summary of past usage exactly as it would go out now.
    GetTelemetryPast,
    /// Подготовка неизменяемого локального пакета, без отправки в поддержку.
    PrepareSupportDiagnostics {
        #[serde(default)]
        space_id: Option<String>,
    },
    GetSpaceRuntimeUpdate {
        space_id: String,
    },
    CheckSpaceRuntimeUpdate {
        space_id: String,
    },
    /// Ручная отправка обращения, независимо от согласия на телеметрию.
    SendSupport {
        request: SupportRequest,
    },
    /// Long-term memory (GAIM), a built-in MCP server shown as its own feature.
    GetMemory,
    /// Connects, starting the sign-in in the system browser when there is no valid one.
    EnableMemory,
    /// Disconnects and forgets the sign-in.
    DisableMemory,
    /// Connects again, signing in again when the sign-in expired.
    ReconnectMemory,
    /// The text of the "Long-term memory" prompt block. `None` restores the built-in text.
    SetMemoryPrompt {
        text: Option<String>,
    },
    /// Whether the block goes into the system message while memory is connected.
    SetMemoryInPrompt {
        enabled: bool,
    },
    /// When the history going to the model is replaced with a summary.
    GetCompactionSettings,
    SetCompactionSettings {
        settings: CompactionSettings,
    },
    /// Compacts the session's history now, or at the next step of a running turn. Not for
    /// sessions on an external agent: they manage their own context.
    CompactSession {
        session_id: String,
    },
    /// The web tools: the search provider, its keys and local addresses.
    GetWebSettings,
    /// A key: `None` keeps the stored one, an empty string removes it.
    SetWebSettings {
        settings: WebSettings,
        #[serde(default)]
        #[ts(optional = nullable)]
        brave_key: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        tavily_key: Option<String>,
    },
    /// How tool calls go to each provider and model.
    GetToolCallModes,
    /// `model` `None` sets the provider's mode, a model overrides it. `mode` `None` removes
    /// the choice: the model follows its provider, the provider goes back to `auto`.
    SetToolCallMode {
        provider_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        model: Option<String>,
        #[serde(default)]
        #[ts(optional = nullable)]
        mode: Option<ToolCallMode>,
    },
    /// Isolated copies of projects. With `session_id`: the copies made by that session and
    /// its children, otherwise all of them.
    ListWorkspaces {
        #[serde(default)]
        #[ts(optional = nullable)]
        session_id: Option<String>,
    },
    /// What the copy changed against the state it was made from.
    GetWorkspaceDiff {
        workspace_id: String,
    },
    /// Brings the copy's changes into the main folder as changes not yet committed. Files
    /// both sides changed in ways that do not merge are reported and nothing is written,
    /// unless `with_conflicts` writes them with conflict markers.
    ApplyWorkspace {
        workspace_id: String,
        #[serde(default)]
        with_conflicts: bool,
    },
    /// Deletes the copy, and its branch when it was never applied. A copy with changes not
    /// applied is deleted only with `force`.
    DeleteWorkspace {
        workspace_id: String,
        #[serde(default)]
        force: bool,
    },
    /// Copies left over from earlier: their session is gone, their folder is gone, or the
    /// folder is not known to Henia.
    ListOrphanWorkspaces,
    /// Deletes the leftover copies that hold no changes. Those with changes are kept and
    /// named in the answer.
    CleanOrphanWorkspaces,
    /// How much room every copy takes: all of it, its build output and its history. Reads
    /// every file, so it takes a while on large copies.
    GetWorkspaceSizes,
    /// Removes the build output (caches such as `target`, the skipped folders) of one copy,
    /// or of every copy whose session is not working. Nothing applying would bring over is
    /// removed; the next build makes it again.
    CleanWorkspaceBuild {
        #[serde(default)]
        #[ts(optional = nullable)]
        workspace_id: Option<String>,
    },
    /// Several attempts at one task, each a subsession of `session_id` in its own copy.
    StartAttempts {
        session_id: String,
        task: String,
        /// 2 to 4.
        count: u32,
        /// Runs in each copy when its attempt ends, for example `cargo test`.
        #[serde(default)]
        #[ts(optional = nullable)]
        check_command: Option<String>,
        /// One engine and model for every attempt, or one per attempt. Empty: the
        /// subsession default.
        #[serde(default)]
        targets: Vec<RunTarget>,
        /// Copies start from the main folder as it is, changes not yet committed included.
        #[serde(default)]
        carry_changes: bool,
        /// Deletes the other copies once one attempt is applied.
        #[serde(default)]
        delete_others: bool,
    },
    /// The attempts started from a session.
    ListAttempts {
        session_id: String,
    },
    /// Applies one attempt of a group, see `ApplyWorkspace`.
    ApplyAttempt {
        group_id: String,
        workspace_id: String,
        #[serde(default)]
        with_conflicts: bool,
    },
    /// Sends the user's remark to one finished attempt: it works on in its own copy, and
    /// its diff, check and spending are taken again when it ends.
    ReviseAttempt {
        group_id: String,
        workspace_id: String,
        note: String,
    },
    /// Stops the attempts still running and deletes every copy of the group.
    DiscardAttempts {
        group_id: String,
    },
    /// A subsession of `parent_id` that works in its own copy of the parent's project.
    CreateIsolatedSubsession {
        parent_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        target: Option<RunTarget>,
        #[serde(default)]
        carry_changes: bool,
    },
    /// Child processes Henia started that are still running, with their memory.
    ListProcesses,
    /// Stops a process Henia started, with everything it started in turn.
    StopProcess {
        pid: u32,
    },
    /// Stops everything a session and its children left running and removes their
    /// temporary files. Answers with the list of processes.
    CleanSessionFootprint {
        session_id: String,
    },
    /// Processes left behind by an earlier run of Henia that ended without stopping them.
    ListOrphanProcesses,
    StopOrphanProcesses,
    /// Full text search over what was said and done in all sessions: messages, tool calls
    /// and their results.
    SearchSessions {
        query: SearchQuery,
    },
    /// Sends `text` in place of the user message `message_id`. The conversation from that
    /// message on is kept as another branch.
    EditMessage {
        session_id: String,
        message_id: String,
        text: String,
    },
    /// Asks the model again for the reply that `message_id` belongs to. The old reply is
    /// kept as another branch.
    RetryMessage {
        session_id: String,
        message_id: String,
    },
    /// Makes branch `index` of the fork after `anchor` the conversation.
    SwitchBranch {
        session_id: String,
        anchor: String,
        index: u32,
    },
    /// Every branch of the session, for export.
    GetBranches {
        session_id: String,
    },
    /// What rolling back to the user message `message_id` would change in the files.
    GetRewindPreview {
        session_id: String,
        message_id: String,
    },
    /// Rolls back to the state just before the user message `message_id`: the files the
    /// agent changed since, the conversation (kept as a branch), or both. Files changed
    /// by hand since the agent's last edit are overwritten only with `force`.
    Rewind {
        session_id: String,
        message_id: String,
        mode: RewindMode,
        #[serde(default)]
        force: bool,
    },
    /// Every rule file of the project and the user's global ones, as the prompt uses them.
    ListRules {
        project_path: String,
    },
    /// Turns one rule file off or on for the project. `path` as `RuleFile::path`.
    SetRuleEnabled {
        project_path: String,
        path: String,
        enabled: bool,
    },
    /// The saved project card, or a draft built from the rule files and the repository.
    GetProjectCard {
        project_path: String,
    },
    /// Saves the card. A confirmed card goes into the prompt of every engine.
    SaveProjectCard {
        project_path: String,
        card: ProjectCard,
    },
    /// Adds a decision to the card, as proposed by the agent.
    AddCardDecision {
        project_path: String,
        text: String,
    },
    /// What spreading the card into AGENTS.md, CLAUDE.md, Cursor and Copilot would change.
    PreviewCardSpread {
        project_path: String,
    },
    /// Writes the files of a preview. Each file is written only while it still has the hash
    /// the preview saw, and never over a Henia block edited by hand.
    ApplyCardSpread {
        project_path: String,
        files: Vec<SpreadApply>,
    },
    /// Files and folders attached to every session of the project.
    GetKnowledge {
        project_path: String,
    },
    SetKnowledge {
        project_path: String,
        knowledge: ProjectKnowledge,
    },
    /// The project's standing requirements and when each was last checked.
    GetPromises {
        project_path: String,
    },
    DeletePromise {
        project_path: String,
        id: u32,
    },
    /// The files a session may change and how many lines. `None` removes the scope.
    SetSessionScope {
        session_id: String,
        scope: Option<TaskScope>,
    },
    /// Hooks of the project: from the settings and from `.henia/hooks.json`.
    GetHooks {
        project_path: String,
    },
    /// Replaces the hooks kept in the settings for the project.
    SaveHooks {
        project_path: String,
        hooks: Vec<Hook>,
    },
    /// Lets the hooks of `.henia/hooks.json` run, as the file is now. A changed file needs
    /// trust again.
    TrustProjectHooks {
        project_path: String,
        trusted: bool,
        /// `HooksView::file_hash` of the file the user looked at. Trust is refused when the
        /// file changed since.
        #[serde(default)]
        #[ts(optional = nullable)]
        hash: Option<String>,
    },
    /// Response styles: the built-in ones, the user's own and the default.
    GetStyles,
    SetStyles {
        settings: StyleSettings,
    },
    /// `None` follows the default style.
    SetSessionStyle {
        session_id: String,
        style: Option<String>,
    },
    /// Subagent lanes: how many run per engine, how many may, and who waits.
    GetSubagentQueue,
    GetEngineSettings,
    SetEngineSettings {
        settings: EngineSettings,
    },
    /// Engines a session can go on with, the limited ones marked.
    ListEngineTargets {
        session_id: String,
        /// Marks the engines that wrote this evidence and the one that would review it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        evidence_id: Option<String>,
    },
    /// Goes on with the same task on another engine: the session's own engine is
    /// replaced and the turn continues there with a handoff package.
    ContinueOn {
        session_id: String,
        target: RunTarget,
    },
    /// Back to the engine the session left for a limit, once that limit has reset.
    ReturnToEngine {
        session_id: String,
    },
    /// The engines given to plan, code and review, for a project or, without a path, for all.
    GetRoles {
        #[serde(default)]
        #[ts(optional = nullable)]
        project_path: Option<String>,
    },
    SetRoles {
        #[serde(default)]
        #[ts(optional = nullable)]
        project_path: Option<String>,
        roles: Roles,
    },
    /// Every subscription and API: what is left, what was spent, and a forecast.
    GetLimitsPanel,
    /// A rough price of sending `text` in the session, before it is sent.
    EstimateCost {
        session_id: String,
        text: String,
    },
    /// One question to several engines at once, answers side by side.
    StartCompare {
        project_path: String,
        prompt: String,
        /// 2 to 4.
        targets: Vec<RunTarget>,
    },
    ListCompares,
    /// Keeps one answer: its session goes on, the others are closed.
    PickCompare {
        group_id: String,
        session_id: String,
    },
    /// A session that plans questions, reads sources on the web and writes a report with links.
    StartResearch {
        project_path: String,
        question: String,
        /// 1 to 30.
        max_sources: u32,
        #[serde(default)]
        #[ts(optional = nullable)]
        max_cost_usd: Option<f64>,
        #[serde(default)]
        #[ts(optional = nullable)]
        target: Option<RunTarget>,
    },
    /// Named groups of sessions in the sidebar, such as "Work" or "Freelance", in order.
    ListProjectGroups,
    /// Adds a group at the end.
    CreateProjectGroup {
        name: String,
    },
    RenameProjectGroup {
        group_id: String,
        name: String,
    },
    /// The new order of the groups. Groups left out keep their place after these.
    ReorderProjectGroups {
        group_ids: Vec<String>,
    },
    SetProjectGroupCollapsed {
        group_id: String,
        collapsed: bool,
    },
    /// Deletes the group. Its sessions stay and go back to the ungrouped list.
    DeleteProjectGroup {
        group_id: String,
    },
    /// Moves the session into a group, or out of every group with `None`. Its subsessions
    /// and subagents go with it; for a child, the whole tree of its root moves.
    MoveSessionToGroup {
        session_id: String,
        group_id: Option<String>,
    },
    /// Starts the agent's own sign-in in the background. Progress arrives as
    /// `AgentSignInUpdated` events with an empty session id. A sign-in already running for
    /// the agent is returned as it is.
    StartAgentSignIn {
        agent_id: String,
    },
    /// Passes the code the sign-in page showed to the waiting CLI.
    SendAgentSignInCode {
        agent_id: String,
        code: String,
    },
    CancelAgentSignIn {
        agent_id: String,
    },
    /// The folders the session may read and edit in besides its project. Each must be an
    /// existing folder. An agent gets them when it starts next.
    SetSessionRoots {
        session_id: String,
        roots: Vec<String>,
    },
    /// Reads a raster already attached to this session or shown in its tool results.
    ReadImage {
        session_id: String,
        path: String,
    },
    /// Reads a bounded chunk of media already exposed in this session.
    ReadMedia {
        session_id: String,
        path: String,
        #[ts(type = "number")]
        offset: u64,
        length: u32,
    },
    /// Saves a file the user attached to a message and answers with its path.
    /// `data` is the content in base64.
    SaveAttachment {
        session_id: String,
        name: String,
        data: String,
    },
    // Secrets the agent uses by name and never sees, and waits for conditions.
    /// Every secret, global and of every project, without values.
    ListSecrets,
    /// Adds a secret or changes one. `value: None` keeps the stored value.
    SaveSecret {
        secret: SecretInput,
    },
    DeleteSecret {
        id: String,
    },
    /// Ends a `wait_for` early. The agent goes on with a cancelled result.
    CancelToolWait {
        session_id: String,
        wait_id: String,
    },
    /// The merge queue: branches of isolated copies merged into their target branch one
    /// at a time. With `session_id`: the items queued from that session and its children.
    ListMergeQueue {
        #[serde(default)]
        #[ts(optional = nullable)]
        session_id: Option<String>,
    },
    /// Queues the branch of a git copy. `target` is the branch to merge into; `None` takes
    /// the branch checked out in the copy's project folder. Queuing a copy again updates
    /// its item and puts it back in line.
    QueueMerge {
        workspace_id: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        target: Option<String>,
    },
    /// Puts a failed item, or one whose conflicts are resolved, back in line.
    RetryMerge {
        item_id: String,
    },
    /// Takes an item out of the queue. Nothing merged is undone.
    RemoveMerge {
        item_id: String,
    },
    /// Who resolves an item's conflicts in source files. `agent`: the session the copy
    /// belongs to gets the hunks and resolves them with its `merge_queue` tool. `user`: the
    /// files are written with conflict markers in the copy, see `MergeFiles`.
    ResolveMerge {
        item_id: String,
        resolver: MergeResolver,
    },
    /// Queues the copies of this session's children by itself when they finish.
    SetAutoMerge {
        session_id: String,
        enabled: bool,
    },
    /// What the session's engine and fallback chain have left, and its budget.
    GetBudget {
        session_id: String,
    },
    /// The budget rules of one session, or the global ones without `session_id`.
    GetBudgetPolicy {
        #[serde(default)]
        #[ts(optional = nullable)]
        session_id: Option<String>,
    },
    /// `None` for a session goes back to the global rules.
    SetBudgetPolicy {
        #[serde(default)]
        #[ts(optional = nullable)]
        session_id: Option<String>,
        policy: Option<BudgetPolicy>,
    },
    /// What deleting the session would take with it, and what stands in the way.
    PreviewDeleteSession {
        session_id: String,
    },
    /// Deletes the session with its subsessions and subagents. It is hidden at once and
    /// purged when the undo window ends. Copies holding work not merged need `force`.
    DeleteSession {
        session_id: String,
        #[serde(default)]
        force: bool,
    },
    /// Brings back a session deleted moments ago, before it is purged.
    UndoDeleteSession {
        session_id: String,
    },
    /// Hides the session and its children from the lists, keeping everything. A running
    /// one stops.
    ArchiveSession {
        session_id: String,
    },
    UnarchiveSession {
        session_id: String,
    },
    // ---- Hardware ----
    /// Open serial ports, running simulators and MQTT links.
    GetHardware,
    /// Serial ports with the board each one probably is.
    ListSerialPorts,
    /// The user opens a port in the serial monitor.
    OpenSerial {
        port: String,
        baud: u32,
    },
    CloseSerial {
        port: String,
    },
    /// The user sends text (or hex bytes) to an open port from the monitor.
    WriteSerial {
        port: String,
        text: String,
        ending: LineEnding,
        #[serde(default)]
        hex: bool,
    },
    /// What an open port printed lately.
    SerialHistory {
        port: String,
    },
    /// Closes every serial port and stops simulators and MQTT links.
    StopAllHardware,
    /// The project's quality settings: the done gate and where visual baselines live,
    /// with the verify commands the gate would run.
    GetQuality {
        project_path: String,
        /// Also the evidence of this session's latest turns, checked against the files as
        /// they are now. The project is then the session's, and the answer has its evidence
        /// and settings only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        session_id: Option<String>,
        /// With `session_id`: the user looked at the result of the turn that ended then
        /// (`SessionInfo::unseen`). The answer has no evidence.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional, type = "number")]
        seen: Option<u64>,
    },
    SaveQuality {
        project_path: String,
        settings: QualitySettings,
    },
    /// Lets the commands of `.henia/verify.json` run, as the file is now. A changed file
    /// needs trust again.
    TrustVerifyFile {
        project_path: String,
        trusted: bool,
        /// `QualityView::file_hash` of the file the user looked at.
        #[serde(default)]
        #[ts(optional = nullable)]
        hash: Option<String>,
    },
    /// Makes the shots of a `visual_compare` run the new baseline of their screens.
    AcceptVisual {
        project_path: String,
        run_id: String,
        /// Screen keys; empty accepts every changed or new screen of the run.
        keys: Vec<String>,
    },
    /// What the open app logged lately. `mark_seen` clears the badge.
    GetAppLogs {
        session_id: String,
        #[serde(default)]
        mark_seen: bool,
    },
    /// The shared board of the project's sessions.
    GetBoard {
        project_path: String,
    },
    /// The user lets go of a session's claim.
    ReleaseBoardClaim {
        project_path: String,
        claim_id: String,
    },
    /// The pull request of the session's branch, asked through the user's `gh` at most now
    /// and then: between that the last answer comes back.
    GetPullRequest {
        session_id: String,
        /// The user asked to look now.
        #[serde(default)]
        now: bool,
    },
    /// What a push and a new pull request would be made of. Changes nothing.
    PreparePullRequest {
        session_id: String,
    },
    /// Commits, pushes and, with `open`, creates the pull request, just as the user saw it.
    /// Never a force push, never into the branch it asks to merge into.
    SendPullRequest {
        session_id: String,
        send: PullRequestSend,
    },
    /// Gives the session's agent what failed in CI, or what the reviewers ask for.
    FixPullRequest {
        session_id: String,
        what: PullRequestFix,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
// One message per send; boxing the response would only add noise.
#[allow(clippy::large_enum_variant)]
pub enum ServerMessage {
    /// First message on every connection.
    Hello {
        protocol_version: u32,
        core_version: String,
    },
    /// Exactly one of `result` and `error` is set.
    Response {
        id: u32,
        result: Option<ResponseData>,
        error: Option<String>,
    },
    Event {
        session_id: String,
        event: Box<Event>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type")]
pub enum ResponseData {
    PushKey {
        public_key: String,
    },
    Look {
        look: Option<Look>,
    },
    Spaces {
        spaces: Vec<Space>,
    },
    SshHosts {
        hosts: Vec<String>,
    },
    SshCheck {
        check: SshCheck,
    },
    SshServer {
        server: SshServer,
        space: Space,
    },
    SpaceFiles {
        data: String,
    },
    Space {
        space: Space,
    },
    SpaceSessions {
        sessions: Vec<SpaceSession>,
    },
    SpaceSessionEvents {
        events: Vec<SpaceSessionEvent>,
    },
    SubagentQueue {
        lanes: Vec<SubagentLane>,
    },
    EngineSettings {
        settings: EngineSettings,
    },
    EngineTargets {
        targets: Vec<EngineTarget>,
    },
    Roles {
        roles: Roles,
        /// The project has roles of its own.
        own: bool,
    },
    LimitsPanel {
        panel: LimitsPanel,
    },
    CostEstimate {
        estimate: CostEstimate,
    },
    CompareGroup {
        group: CompareGroup,
    },
    CompareGroups {
        groups: Vec<CompareGroup>,
    },
    Ok,
    Sessions {
        sessions: Vec<SessionInfo>,
    },
    SessionPage {
        page: Box<SessionPage>,
    },
    SessionContent {
        content: SessionContent,
    },
    Session {
        session: Box<SessionSnapshot>,
    },
    /// `queue_id` is set when the text was queued behind a running turn.
    MessageAccepted {
        queue_id: Option<String>,
    },
    ReviewCapture {
        draft: ReviewDraft,
        capture: Option<ReviewScreen>,
    },
    ReviewDraft {
        draft: ReviewDraft,
    },
    Providers {
        providers: Vec<ProviderInfo>,
    },
    Provider {
        provider: ProviderInfo,
    },
    ProviderTest {
        ok: bool,
        message: String,
    },
    Models {
        models: Vec<ModelInfo>,
    },
    ProviderPresets {
        presets: Vec<ProviderPreset>,
    },
    ModelCatalog {
        catalog: ModelCatalog,
    },
    Agents {
        agents: Vec<AgentInfo>,
    },
    AgentRegistry {
        registry: AgentRegistry,
    },
    AgentInstalled {
        /// The command that ran.
        command: String,
        output: String,
    },
    Inventory {
        items: Vec<InventoryItem>,
        /// Notes for the whole list, such as about cloud connectors.
        #[serde(default)]
        notes: Vec<String>,
    },
    ImportReport {
        results: Vec<ImportResult>,
    },
    Skills {
        skills: Vec<Skill>,
    },
    DelegationSettings {
        settings: DelegationSettings,
        /// Whether these are the project's own rules.
        project_specific: bool,
    },
    Sandbox {
        view: SandboxView,
    },
    AgentTypes {
        types: Vec<AgentType>,
    },
    Usage {
        report: UsageReport,
    },
    Limits {
        limits: Limits,
    },
    UsageSummary {
        summary: UsageSummary,
    },
    LimitSettings {
        settings: LimitSettings,
    },
    AutoSettings {
        settings: AutoSettings,
    },
    GenerationSettings {
        settings: GenerationSettings,
    },
    AppInfo {
        info: AppInfo,
    },
    PermissionRules {
        rules: Vec<PermissionRule>,
    },
    ComputerUse {
        status: ComputerUseStatus,
    },
    Browser {
        browser: BrowserStatus,
    },
    BrowserSites {
        sites: Vec<BrowserSite>,
    },
    Network {
        settings: NetworkSettings,
        /// Where phones reach Henia while it listens, such as `http://192.168.1.20:47821`.
        address: Option<String>,
        /// Whether the connection is encrypted. It is not: anyone on the same network can
        /// read the traffic, so the UI warns when it is turned on.
        encrypted: bool,
    },
    Pairing {
        pairing: Pairing,
    },
    Devices {
        devices: Vec<Device>,
    },
    Remote {
        status: RemoteStatus,
    },
    RemotePairing {
        pairing: RemotePairing,
    },
    /// The phone's own device after `ForkRemoteDevice`.
    RemoteDeviceForked {
        device_id: String,
        token: String,
    },
    Schedule {
        schedule: Schedule,
    },
    ScheduleHook {
        hook: ScheduleHook,
    },
    Schedules {
        schedules: Vec<Schedule>,
    },
    McpServers {
        servers: Vec<McpServer>,
    },
    McpServer {
        server: McpServer,
    },
    McpTools {
        tools: Vec<McpTool>,
    },
    McpResources {
        resources: Vec<McpResource>,
    },
    /// Text of a resource or a filled-in prompt.
    McpText {
        text: String,
    },
    McpPrompts {
        prompts: Vec<McpPrompt>,
    },
    /// A `data:` address, or none when the server has no icon to show.
    McpIcon {
        icon: Option<String>,
    },
    McpLoginStarted {
        url: String,
    },
    SystemPrompt {
        prompt: SystemPromptView,
    },
    LastRequest {
        request: Option<RawRequest>,
    },
    Telemetry {
        telemetry: TelemetryStatus,
    },
    /// The text of `telemetry/schema.json`.
    TelemetrySchema {
        schema: String,
    },
    TelemetrySent {
        sent: TelemetrySent,
    },
    /// The request body of the summary of past usage, byte for byte.
    TelemetryPast {
        body: String,
    },
    Support {
        outcome: SupportOutcome,
    },
    SupportDiagnostics {
        preview: SupportDiagnosticsPreview,
    },
    SpaceRuntimeUpdate {
        update: SpaceRuntimeUpdate,
    },
    Memory {
        memory: MemoryStatus,
    },
    CompactionSettings {
        settings: CompactionSettings,
    },
    WebSettings {
        web: WebStatus,
    },
    ToolCallModes {
        modes: Vec<ToolCallModeRule>,
    },
    Workspaces {
        workspaces: Vec<WorkspaceStatus>,
    },
    WorkspaceDiff {
        diff: WorkspaceDiff,
    },
    Applied {
        outcome: ApplyOutcome,
    },
    /// What `CleanOrphanWorkspaces` did, by copy id.
    Cleaned {
        deleted: Vec<String>,
        kept: Vec<String>,
    },
    WorkspaceSizes {
        sizes: Vec<WorkspaceSize>,
    },
    /// What `CleanWorkspaceBuild` freed, and the copies left alone because their session
    /// was working.
    BuildCleaned {
        #[ts(type = "number")]
        freed_bytes: u64,
        busy: Vec<String>,
    },
    AttemptGroup {
        group: AttemptGroup,
    },
    AttemptGroups {
        groups: Vec<AttemptGroup>,
    },
    Processes {
        processes: Vec<ProcessInfo>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        system_load: Option<SystemLoad>,
    },
    OrphanProcesses {
        processes: Vec<OrphanProcess>,
    },
    SearchResults {
        hits: Vec<SearchHit>,
        /// Older sessions are still being indexed: results may be missing.
        indexing: bool,
    },
    Branches {
        forks: Vec<ForkTails>,
    },
    RewindPreview {
        preview: RewindPreview,
    },
    Rewound {
        /// Files put back.
        files: Vec<String>,
        /// The text of the message rolled back to, for the composer.
        text: String,
    },
    Rules {
        rules: Vec<RuleFile>,
    },
    ProjectCard {
        /// `None` until the user saves one.
        card: Option<ProjectCard>,
        /// Built from the rule files and the repository while there is no card.
        draft: Option<ProjectCard>,
    },
    CardSpread {
        files: Vec<SpreadFile>,
    },
    Knowledge {
        knowledge: KnowledgeView,
    },
    Promises {
        promises: Vec<ProjectPromise>,
    },
    Hooks {
        hooks: HooksView,
    },
    Styles {
        styles: StylesView,
    },
    /// Every project group, in order.
    ProjectGroups {
        groups: Vec<ProjectGroup>,
    },
    AgentSignIn {
        sign_in: AgentSignIn,
    },
    /// A bounded raster image as a data URL.
    ImageData {
        data_url: String,
    },
    MediaData {
        data: String,
        mime: String,
        #[ts(type = "number")]
        total_size: u64,
    },
    /// Where an attached file was saved.
    Attachment {
        path: String,
    },
    Secrets {
        secrets: Vec<SecretInfo>,
    },
    MergeQueue {
        items: Vec<MergeItem>,
        /// The session's children's copies are queued by themselves.
        auto: bool,
    },
    MergeItem {
        item: MergeItem,
    },
    /// The files in conflict. For the user: with conflict markers, in the copy's folder
    /// `root`; for the agent `root` is empty.
    MergeFiles {
        root: String,
        files: Vec<String>,
    },
    Budget {
        report: BudgetReport,
    },
    BudgetPolicy {
        policy: BudgetPolicy,
        /// The session has rules of its own.
        own: bool,
    },
    DeletePreview {
        preview: DeletePreview,
    },
    /// The session is hidden; it can be brought back until `undo_until` (Unix ms).
    SessionDeleted {
        #[ts(type = "number")]
        undo_until: u64,
    },
    Hardware {
        hardware: HardwareStatus,
    },
    SerialPorts {
        ports: Vec<SerialPortInfo>,
    },
    SerialLines {
        port: String,
        lines: Vec<SerialLine>,
    },
    Quality {
        quality: QualityView,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        evidence: Option<Vec<TaskEvidence>>,
    },
    VisualAccepted {
        keys: Vec<String>,
    },
    AppLogs {
        entries: Vec<AppLogEntry>,
        url: Option<String>,
    },
    Board {
        board: BoardView,
    },
    PullRequest {
        view: PullRequestView,
    },
    PullRequestDraft {
        draft: PullRequestDraft,
    },
    /// `cleaned`: the texts had values of secrets or folders of this computer in them.
    /// Nothing was sent; the user looks at them again.
    PullRequestSent {
        #[ts(optional = nullable)]
        view: Option<PullRequestView>,
        #[ts(optional = nullable)]
        cleaned: Option<PullRequestTexts>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type")]
// Events are built once and moved to the clients; boxing the session would only add noise.
#[allow(clippy::large_enum_variant)]
pub enum Event {
    SpaceCoreMessage {
        space_id: String,
        connection_id: String,
        data: String,
    },
    SpaceCoreClosed {
        space_id: String,
        connection_id: String,
        code: u32,
    },
    SpaceRuntimeUpdateChanged {
        space_id: String,
        update: SpaceRuntimeUpdate,
    },
    SpaceTerminalData {
        space_id: String,
        project_id: String,
        data: String,
    },
    SpaceTerminalClosed {
        space_id: String,
        project_id: String,
        code: u32,
    },
    SpaceFrame {
        space_id: String,
        frame: String,
        width: u32,
        height: u32,
    },
    SessionUpdated {
        session: SessionInfo,
    },
    /// An assistant message began streaming.
    MessageStarted {
        message_id: String,
    },
    TextDelta {
        /// UTF-8 byte position before append; absent for legacy/transformed streams.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        #[ts(type = "number")]
        offset: Option<u64>,
        message_id: String,
        text: String,
    },
    ReasoningDelta {
        /// UTF-8 byte position before append; absent for legacy/transformed streams.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        #[ts(type = "number")]
        offset: Option<u64>,
        message_id: String,
        text: String,
    },
    /// Sent again with the same `call_id` when an external agent says more about the call:
    /// many name it first and send the command or the file a moment later. Clients from
    /// before 0.1.71 pass over the repeat.
    ToolCallStarted {
        message_id: String,
        call_id: String,
        name: String,
        /// Raw JSON arguments as sent by the model.
        arguments: String,
        /// What the call does, as worded by an external agent.
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        kind: Option<ToolCallKind>,
    },
    /// Live output of a running tool (shell).
    ToolCallOutput {
        call_id: String,
        stream: OutputStream,
        chunk: String,
    },
    ToolCallFinished {
        call_id: String,
        result: ToolResult,
        is_error: bool,
    },
    /// A program the agent started (a command or a terminal) serves an app on this
    /// computer: something in its process tree listens on a local port. Sent with
    /// `running` once per URL, and with `running: false` when the program ends or the
    /// server moves to another port.
    LocalApp {
        pid: u32,
        url: String,
        running: bool,
    },
    /// The turn waits until the client answers with `ResolvePermission`.
    PermissionRequested {
        request: PermissionRequest,
    },
    /// The agent asked the owner something (`ask_owner`), or a queued answer was dropped
    /// and the question is open again. Answered with `AnswerQuestion`.
    QuestionAsked {
        question: OwnerQuestion,
    },
    /// The question is closed: answered or skipped.
    QuestionClosed {
        question_id: String,
    },
    PlanUpdated {
        plan: Vec<PlanItem>,
    },
    InputQueued {
        queue_id: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        origin: Option<MessageOrigin>,
    },
    /// A user message entered the conversation. `queue_id` is set if it was queued.
    InputDelivered {
        queue_id: Option<String>,
        message: Message,
    },
    InputCancelled {
        queue_id: String,
    },
    /// A user message left the conversation before anything answered it: its turn was
    /// waiting for a connection and the user cancelled the wait. It was never sent.
    InputWithdrawn {
        message_id: String,
    },
    /// Old tool outputs were replaced with a placeholder to free context.
    ContextTrimmed {
        trimmed_results: u32,
    },
    /// The older part of the history going to the model was replaced with a summary. The
    /// messages stay in the session as they were.
    HistoryCompacted {
        compaction: Compaction,
    },
    TurnFinished {
        reason: TurnEnd,
        usage: Usage,
        /// USD, when the model has known pricing.
        cost: Option<f64>,
        /// False when the engine did not report its tokens: `usage` is then not a measurement.
        #[serde(default = "yes")]
        usage_known: bool,
        /// What backs the result of a turn that changed files, as it was when the turn
        /// ended. A field here and not an event of its own: older clients ignore it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional)]
        evidence: Option<Box<TaskEvidence>>,
    },
    /// A queued message was asked to go now (`SendNow` or `Delivery::Now`).
    InputSentNow {
        queue_id: String,
    },
    /// One model request (or one agent turn) was counted. Totals include subsessions
    /// and subagents of the session's root.
    UsageRecorded {
        record: UsageRecord,
        session_total: UsageTotals,
        root_session_id: String,
        root_total: UsageTotals,
    },
    /// A provider reported its balance or rate limits.
    LimitsUpdated {
        limits: ProviderLimits,
    },
    /// The turn is paused by a limit. The session state says which kind.
    TurnPaused {
        wait: LimitWait,
    },
    /// A paused turn goes on, from where it stopped.
    TurnResumed {
        /// The user continued it before the wait ended.
        manual: bool,
    },
    /// Sent with the session id of whatever changed it, after spending is counted and
    /// when a session starts or stops working or waiting.
    UsageSummaryUpdated {
        summary: UsageSummary,
    },
    /// A frame of the embedded browser's page, JPEG in base64. Sent with an empty session id.
    BrowserFrame {
        frame: String,
        width: u32,
        height: u32,
    },
    /// Sent with an empty session id.
    BrowserUpdated {
        browser: BrowserStatus,
    },
    /// How the `auto` mode decided a call, with the reason. Kept in the session's history.
    AutoDecided {
        decision: AutoDecision,
    },
    ScheduleUpdated {
        schedule: Schedule,
    },
    ScheduleRemoved {
        schedule_id: String,
    },
    /// A schedule put its prompt into the session's queue.
    ScheduleFired {
        schedule_id: String,
    },
    /// A task run ended or needs the user. Sent with an empty session id.
    TaskNotice {
        notice: TaskNotice,
    },
    /// A server connected, failed, needs a login or changed. Sent with an empty session id.
    McpServerUpdated {
        server: McpServer,
    },
    /// Long-term memory changed: connected, signed out, or a new reading of its records and
    /// limit. Sent with an empty session id.
    MemoryUpdated {
        memory: MemoryStatus,
    },
    /// Remote access changed: the relay connection, a phone came or went, a pairing ended.
    /// Sent with an empty session id, only to clients on this computer.
    RemoteUpdated {
        status: RemoteStatus,
    },
    /// A paired phone connected, for a quiet notification when the user wants them. Sent
    /// with an empty session id, only to clients on this computer.
    RemoteDeviceConnected {
        name: String,
    },
    /// The agent started a new conversation after restoration failed. Work continues.
    ConversationReset {
        id: String,
        agent_name: String,
    },
    Error {
        message: String,
    },
    /// Attempts started from this session changed: one ended, was checked or applied.
    AttemptsUpdated {
        group: AttemptGroup,
    },
    /// Copies of this session or its children were made, applied or deleted.
    WorkspacesChanged,
    /// The conversation was edited, retried, rewound or switched to another branch: the
    /// client loads the session again. Not stored.
    HistoryChanged,
    /// A hook ran. Its output also went to the agent.
    HookRan {
        /// Tells a replayed event from a new one.
        #[serde(default)]
        id: String,
        event: HookEvent,
        command: String,
        blocked: bool,
        output: String,
        #[serde(default)]
        #[ts(optional = nullable)]
        exit_code: Option<i32>,
        #[serde(default)]
        timed_out: bool,
    },
    /// The session went on on another engine. The feed shows it as one quiet line.
    EngineHandoff {
        handoff: Handoff,
    },
    /// The review engine read the changes of the last task.
    ReviewReady {
        review: Review,
    },
    CompareUpdated {
        group: CompareGroup,
    },
    /// An agent's sign-in moved on. Sent with an empty session id, only to clients on this
    /// computer: the page and the code are for the person at it.
    AgentSignInUpdated {
        sign_in: AgentSignIn,
    },
    /// A `wait_for` started, met its conditions, timed out or was cancelled. The feed shows
    /// one quiet live line; the time is counted by the client from `started_at`.
    WaitUpdated {
        wait: WaitInfo,
    },
    /// An item of the merge queue changed. Sent to the session the copy belongs to.
    MergeUpdated {
        item: MergeItem,
    },
    /// The budget or a limit is near or reached. The feed shows it as one quiet line.
    BudgetNotice {
        notice: BudgetNotice,
    },
    /// A serial port opened or closed, a simulator or an MQTT link started or stopped.
    HardwareUpdated {
        hardware: HardwareStatus,
    },
    /// New lines from an open serial port, a batch about every 100 ms.
    SerialData {
        port: String,
        lines: Vec<SerialLine>,
    },
    /// New MQTT messages of a session's link, a batch about every 100 ms: the live chart
    /// of numeric telemetry.
    MqttData {
        broker: String,
        session_id: String,
        messages: Vec<MqttMessage>,
    },
    /// The checks before a turn ends ran. The feed shows one quiet line.
    GateRan {
        gate: GateRun,
    },
    /// The open app logged errors or warnings nobody looked at yet. Sent to the session
    /// that opened it, not stored.
    AppLogsUpdated {
        errors: u32,
        warnings: u32,
        url: Option<String>,
    },
    /// The project's board changed. Sent with an empty session id.
    BoardUpdated {
        board: BoardView,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Running,
    /// Waiting for a permission answer.
    WaitingForUser,
    Done,
    Error,
    /// Paused by a provider or agent limit; see `SessionInfo::limit_wait`. Continues by
    /// itself when the wait ends if auto-continue is on.
    WaitingForLimit,
    /// The provider account has no balance left. Continues only when the user says so.
    NeedsBalance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Ask before edits and commands.
    Ask,
    /// Edits inside the project without asking, commands still ask.
    AcceptEdits,
    /// Read only.
    Plan,
    FullAccess,
    /// Reads, safe commands and edits inside the project run; network, installs, deletion,
    /// history rewriting, sending data out and anything outside the project ask. Unclear
    /// cases go to the judge model when one is set, otherwise they ask.
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum TurnEnd {
    Finished,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream {
    Stdout,
    Stderr,
}

fn yes() -> bool {
    true
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// A question the agent asked the owner with `ask_owner`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OwnerQuestion {
    pub id: String,
    /// The tool call that asked.
    pub call_id: String,
    pub question: String,
    pub options: Vec<String>,
    /// The turn is stopped until the answer comes.
    pub wait: bool,
    /// An answer given earlier that did not reach the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub draft: Option<String>,
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub created_at: u64,
}

/// How the last turn ended, until the user looks at it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UnseenResult {
    /// When it ended, Unix time in milliseconds.
    #[ts(type = "number")]
    pub at: u64,
    /// What backs it, when it changed files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outcome: Option<EvidenceOutcome>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub project_path: String,
    pub state: SessionState,
    pub permission_mode: PermissionMode,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Limits and pricing of the selected model, when the provider reports them.
    pub model_info: Option<ModelInfo>,
    /// Size of the context as of the last model response.
    pub context_tokens: u32,
    pub last_error: Option<String>,
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number")]
    pub updated_at: u64,
    /// Who runs the turns of this session.
    #[serde(default)]
    pub engine: EngineInfo,
    /// Subsessions and subagents: the session that started this one.
    #[serde(default)]
    pub parent_id: Option<String>,
    /// For a subagent or a subsession started by a tool call: that call in the parent.
    #[serde(default)]
    pub parent_call_id: Option<String>,
    #[serde(default)]
    pub kind: SessionKind,
    /// 0 for a top-level session.
    #[serde(default)]
    pub depth: u32,
    /// Subagents: the type it was started as.
    #[serde(default)]
    pub agent_type: Option<String>,
    /// Set while the state is `waiting_for_limit` or `needs_balance`.
    #[serde(default)]
    pub limit_wait: Option<LimitWait>,
    /// `None` follows the global setting.
    #[serde(default)]
    pub auto_continue: Option<bool>,
    /// Set when the session works in an isolated copy: `project_path` is the copy.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// The files and the number of lines this session may change.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<TaskScope>,
    /// The response style picked for this session. `None` follows the default.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub style: Option<String>,
    /// Set after a handoff for a limit: the engine to go back to when it resets.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub relay: Option<RelayReturn>,
    /// The project group the session is listed in. A child is listed under its parent,
    /// whose group it shares. An id no group has any more counts as no group.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub group_id: Option<String>,
    /// The context window of the current engine and model, in tokens, as the agent or the
    /// model catalog reports it. `None` when nobody reported one: no limit is made up.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub context_limit: Option<u32>,
    /// More folders the session may read and edit in, besides the project.
    #[serde(default)]
    pub extra_roots: Vec<String>,
    /// The user named the session: titles made from the conversation no longer replace it.
    #[serde(default)]
    pub title_by_user: bool,
    /// The task whose run started this session, for a new session per run.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub task_id: Option<String>,
    /// Set when a turn finished or failed and the user has not opened the session since.
    /// Never for a subagent: its work is part of its parent's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub unseen: Option<UnseenResult>,
    /// How many questions of `ask_owner` wait for the owner.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[ts(as = "Option<u32>", optional)]
    pub open_questions: u32,
    /// Set while the session is archived: hidden from the lists, kept as it is.
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub archived_at: Option<u64>,
    /// Set from a delete until the undo window ends and the session is purged.
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub deleted_at: Option<u64>,
}

/// What deleting a session takes with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DeletePreview {
    pub session_id: String,
    pub title: String,
    pub subsessions: u32,
    pub subagents: u32,
    /// The session or one of its children is running: it stops.
    pub running: bool,
    /// Tasks that run in these sessions and go with them.
    pub tasks: u32,
    /// Isolated copies holding work not merged into the project.
    pub unmerged: Vec<UnmergedCopy>,
    /// Why the session cannot be deleted now, such as a merge of one of its copies.
    pub blocked: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UnmergedCopy {
    pub workspace_id: String,
    pub label: String,
    pub changed_files: u32,
}

/// A named group of sessions in the sidebar, such as "Work" or "Freelance".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectGroup {
    pub id: String,
    pub name: String,
    /// Place in the sidebar, from 0.
    pub order: u32,
    /// Whether the sidebar shows the group folded.
    pub collapsed: bool,
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LimitWait {
    pub kind: LimitWaitKind,
    /// `provider:<id>` or `agent:<id>`.
    pub engine: String,
    /// When the turn continues by itself, Unix time in milliseconds. `None`: only when the
    /// user continues it (no balance, auto-continue off, or a wait beyond the maximum).
    #[ts(type = "number | null")]
    pub until: Option<u64>,
    /// How many times in a row this turn was paused.
    pub attempt: u32,
    /// What the provider or agent said.
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum LimitWaitKind {
    /// The provider said when the limit resets.
    Reset,
    /// A limit without a known reset time: tried again after growing pauses.
    Backoff,
    /// No balance: nothing to wait for.
    Balance,
    /// No connection to the provider: tried again by itself after growing pauses, and
    /// sent once it is reachable.
    Offline,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LimitSettings {
    pub auto_continue: bool,
    /// Longer waits are not continued by themselves.
    pub max_wait_minutes: u32,
    /// Tries in a row a turn continues by itself after a limit; then it waits for the user.
    /// Each try sends the request again.
    #[serde(default = "default_limit_attempts")]
    pub max_attempts: u32,
}

pub const DEFAULT_LIMIT_ATTEMPTS: u32 = 6;

fn default_limit_attempts() -> u32 {
    DEFAULT_LIMIT_ATTEMPTS
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AutoSettings {
    /// The judge for unclear cases. Without both, unclear cases ask the user.
    pub judge_provider_id: Option<String>,
    pub judge_model: Option<String>,
}

/// A summary that stands in for the older part of a session's history in requests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Compaction {
    pub id: String,
    pub summary: String,
    /// The last message the summary covers. Later messages go to the model as they are.
    pub upto_message_id: String,
    /// Messages the summary stands in for, those of earlier compactions included.
    pub compacted_messages: u32,
    /// Started by the threshold rather than by the user.
    pub auto: bool,
    /// The model that wrote the summary.
    pub model: Option<String>,
    /// Estimated tokens of the request before and after.
    pub tokens_before: u32,
    pub tokens_after: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CompactionSettings {
    /// Compact by itself once a request reaches the threshold.
    pub enabled: bool,
    /// Share of the model's context window, in percent.
    pub threshold_percent: u32,
    /// The window assumed when neither the provider nor the model data say.
    pub default_window: u32,
    /// The model that writes summaries. Without both, the session's own model does.
    pub provider_id: Option<String>,
    pub model: Option<String>,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            threshold_percent: 80,
            default_window: 128_000,
            provider_id: None,
            model: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum WebSearchProvider {
    /// Venice's search, through a connected Venice provider.
    Venice,
    Brave,
    Tavily,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WebSettings {
    /// `None`: no `web_search` tool.
    pub search_provider: Option<WebSearchProvider>,
    /// The Venice provider to search with. `None`: the first one connected.
    pub venice_provider_id: Option<String>,
    /// Let `web_fetch` reach localhost, private networks and link-local addresses.
    pub allow_local: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WebStatus {
    pub settings: WebSettings,
    pub has_brave_key: bool,
    pub has_tavily_key: bool,
    /// The Venice provider search would use, if there is one.
    pub venice_provider_id: Option<String>,
}

/// How tool calls reach a model.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallMode {
    /// Native function calling, falling back to text when the provider rejects tools or
    /// the model writes its calls as text.
    #[default]
    Auto,
    Native,
    /// Tools described in the system message, calls written as `<tool_call>` tags.
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ToolCallModeRule {
    pub provider_id: String,
    /// `None`: the provider's mode.
    pub model: Option<String>,
    pub mode: ToolCallMode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AutoOutcome {
    /// Ran without asking.
    Allowed,
    /// Went to the user.
    Asked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AutoDecider {
    Rules,
    Judge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AutoDecision {
    pub call_id: String,
    pub tool: String,
    pub command: Option<String>,
    pub path: Option<String>,
    pub outcome: AutoOutcome,
    pub decided_by: AutoDecider,
    pub reason: String,
}

/// What `CreateSchedule` and `UpdateSchedule` take. With `kind` the task runs on that
/// schedule; without it the older fields say when: exactly one of `at` and `delay_minutes`
/// for the first run (neither: now plus the interval), and `every_minutes` to repeat.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NewSchedule {
    /// The session the task runs in, or for a new session per run the one it was made
    /// from (its project is used). May be empty when `project_path` is given.
    #[serde(default)]
    pub session_id: String,
    pub prompt: String,
    #[ts(type = "number | null")]
    pub at: Option<u64>,
    pub delay_minutes: Option<u32>,
    pub every_minutes: Option<u32>,
    /// A repeating schedule ends after this many runs.
    pub max_runs: Option<u32>,
    /// Unix time in milliseconds after which it ends. Repeating schedules an agent makes
    /// end after seven days unless told otherwise, and after thirty at most.
    #[ts(type = "number | null")]
    pub expires_at: Option<u64>,
    /// A short name for the task list. Without one, the start of the prompt.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub kind: Option<ScheduleKind>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub mode: Option<TaskMode>,
    /// The project of a new session per run, when not the one of `session_id`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_path: Option<String>,
    /// Engines in order. A run starts on the first one that is not limited and goes on on
    /// the next at a limit, an empty balance or when the engine is unavailable. Empty: the
    /// session's own engine.
    #[serde(default)]
    pub chain: Vec<RunTarget>,
    /// A tray notification when a run ends with a result or needs the user.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub notify: Option<bool>,
}

/// When a task runs. Times of a cron schedule are local.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScheduleKind {
    /// Every so many minutes.
    Every { minutes: u32 },
    /// Five fields: minute, hour, day of the month, month, day of the week (0 or 7 is
    /// Sunday). Each is `*`, a number, a range `a-b`, a list `a,b` or a step `*/n`.
    Cron { expr: String },
    /// The agent says when it runs next, between the two bounds. Without an answer, after
    /// `max_minutes`.
    SelfPaced { min_minutes: u32, max_minutes: u32 },
    /// Once, at `next_run`.
    Once,
    /// When something happens, not at a time: `next_run` means nothing.
    Event {
        on: Vec<EventSource>,
        /// Only this branch and its pull requests. Without one: every open pull request of
        /// the repository and its main branch.
        #[serde(default)]
        #[ts(optional = nullable)]
        branch: Option<String>,
        /// Runs that events may start within an hour. What happens beyond waits.
        max_per_hour: u32,
    },
}

/// What starts a task of the kind `Event`. GitHub is asked through the user's own `gh`;
/// only the project's people and the apps installed in the repository count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    /// The checks of a commit ended and at least one failed.
    CiFailed,
    /// A pull request was opened or got new commits.
    PullRequest,
    /// Someone other than the author and the user of `gh` wrote a review or a comment.
    ReviewComment,
    /// A program on this computer called the task's address.
    Webhook,
}

/// How watching for a task's events goes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EventWatch {
    /// GitHub was asked and has answered since the task was made or changed.
    #[serde(default)]
    pub ready: bool,
    /// Why GitHub cannot be asked.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub block: Option<PullRequestBlock>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    /// Events that wait: the session is busy or the hour's runs are used up.
    #[serde(default)]
    pub waiting: u32,
    /// Branches left alone: the agent's own commits kept failing there.
    #[serde(default)]
    pub held: Vec<String>,
}

/// Where a local program calls a task, and what it sends as `Authorization: Bearer`.
#[derive(Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScheduleHook {
    pub url: String,
    pub secret: String,
}

impl std::fmt::Debug for ScheduleHook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScheduleHook")
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

/// What a run was started by.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RunEvent {
    pub source: EventSource,
    /// A pull request with its number, or a branch. Written by other people. Empty for a
    /// webhook.
    pub title: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum TaskMode {
    /// Every run goes on in the same session: the agent remembers the earlier runs.
    #[default]
    Continue,
    /// Every run starts a session of its own, all of them in a project group named after
    /// the task.
    NewSession,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Schedule {
    pub id: String,
    /// The session the task runs in; for a new session per run, the one of the last run
    /// (or the one it was made from before the first).
    pub session_id: String,
    pub prompt: String,
    /// Unix time in milliseconds of the next run.
    #[ts(type = "number")]
    pub next_run: u64,
    pub every_minutes: Option<u32>,
    pub max_runs: Option<u32>,
    #[ts(type = "number | null")]
    pub expires_at: Option<u64>,
    pub runs: u32,
    #[ts(type = "number | null")]
    pub last_run: Option<u64>,
    /// `user` or `agent`.
    pub created_by: String,
    #[serde(default)]
    pub name: String,
    pub kind: ScheduleKind,
    #[serde(default)]
    pub mode: TaskMode,
    #[serde(default)]
    pub project_path: String,
    /// The project group the sessions of a new session per run go to.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub group_id: Option<String>,
    #[serde(default)]
    pub chain: Vec<RunTarget>,
    /// The permission mode a new session per run starts in: the one of the session the
    /// task was made from, so an unattended run does not wait at every step.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub permission_mode: Option<PermissionMode>,
    #[serde(default)]
    pub paused: bool,
    /// Ran for the last time; kept in the list with its history until deleted or changed.
    #[serde(default)]
    pub done: bool,
    #[serde(default = "yes")]
    pub notify: bool,
    /// The newest runs, newest last.
    #[serde(default)]
    pub history: Vec<TaskRun>,
    #[serde(default)]
    #[ts(type = "number")]
    pub created_at: u64,
    /// Only for a task that events start.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub watch: Option<EventWatch>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskRun {
    #[ts(type = "number")]
    pub started_at: u64,
    #[serde(default)]
    #[ts(type = "number | null")]
    pub finished_at: Option<u64>,
    pub session_id: String,
    /// The engine the run is on, or ended on.
    pub engine_label: String,
    pub outcome: TaskOutcome,
    /// Engines the run went on to, in order.
    #[serde(default)]
    pub switches: Vec<TaskSwitch>,
    /// The start of the last answer, or the error.
    #[serde(default)]
    pub summary: String,
    /// What happened, for a run that events started.
    #[serde(default)]
    pub events: Vec<RunEvent>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum TaskOutcome {
    Running,
    Finished,
    /// Waits for the user: a question or a permission.
    NeedsUser,
    Error,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskSwitch {
    pub from_label: String,
    pub to_label: String,
    pub cause: SwitchCause,
    #[ts(type = "number")]
    pub at: u64,
}

/// Why a task went on on another engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SwitchCause {
    /// A subscription or rate limit.
    Limit,
    /// No balance or credits left.
    Balance,
    /// Sign-in expired, the server is down, the agent would not start.
    Unavailable,
    /// The first engine's limit has reset: the run starts there again.
    Return,
}

/// A run of a task ended with something to show, or needs the user. The desktop app shows
/// a tray notification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskNotice {
    pub schedule_id: String,
    pub name: String,
    pub session_id: String,
    pub outcome: TaskOutcome,
    pub text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageSummary {
    pub today: UsageTotals,
    pub month: UsageTotals,
    pub running_sessions: u32,
    pub waiting_for_user: u32,
    pub waiting_for_limit: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    #[default]
    Main,
    /// Lives on its own and is listed with the sessions.
    Subsession,
    /// Lives within its parent's turn and is shown inside the parent.
    Subagent,
}

/// When a message sent during a running turn reaches the model.
///
/// `queue`: at the next step boundary, that is after the model's current answer has
/// finished streaming and every tool call it asked for has a result (for an external agent:
/// after its current turn ends). `now`: as soon as possible without losing work. Text being
/// streamed is cut off and kept as a partial answer; a running tool call finishes, the
/// calls planned after it in the same step are skipped with a note to the model; a waiting
/// permission request stays open. External agents cannot take input mid-turn, so their
/// turn is cancelled (the agent keeps its context) and the message starts a new one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    #[default]
    Queue,
    Now,
}

/// The engine and model a subsession or subagent runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RunTarget {
    /// The same engine and model as the parent.
    Inherit,
    Henia {
        provider_id: String,
        model: String,
    },
    /// `model` is a value of the agent's model option; `None` leaves the agent's default.
    Agent {
        agent_id: String,
        model: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DelegationSettings {
    /// The kind of child to create when the caller does not choose one.
    #[serde(default)]
    pub mode: DelegationMode,
    pub subsession_target: RunTarget,
    pub subagent_target: RunTarget,
    /// Children of one session running at once.
    pub max_concurrent: u32,
    /// How deep children may start their own children (1: children only).
    pub max_depth: u32,
    /// Where children work unless told otherwise.
    #[serde(default)]
    pub isolation: IsolationMode,
    /// Folders a plain copy of a folder that is not a git repository leaves out.
    #[serde(default = "default_copy_skips")]
    pub copy_skips: Vec<String>,
}

/// The isolation of commands by the operating system: they read everything and write only
/// to the project, its git folder, the session's temporary folder and the caches of build
/// tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SandboxSettings {
    pub enabled: bool,
    /// Commands get no network. Refused where the system cannot do it.
    #[serde(default)]
    pub block_network: bool,
    /// More folders the commands may write to.
    #[serde(default)]
    pub folders: Vec<String>,
}

/// What the operating system limits the commands with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SandboxMethod {
    LowIntegrity,
    Landlock,
    Bubblewrap,
    Seatbelt,
}

/// What the isolation covers for an engine on this system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SandboxCoverage {
    /// The agent's whole process tree, its own file tools included.
    Full,
    /// The commands. The engine's own file tools stay under the permissions alone.
    Commands,
    /// It cannot be limited here, so with the isolation on it does not start.
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SandboxEngine {
    /// The agent's id; `None` for Henia's own engine.
    pub agent_id: Option<String>,
    /// `None` stands for every other agent.
    pub name: Option<String>,
    pub coverage: SandboxCoverage,
    /// Whether `block_network` reaches its commands.
    pub network: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SandboxView {
    pub settings: SandboxSettings,
    /// Whether these are the project's own settings.
    pub project_specific: bool,
    /// `None` when commands cannot be limited on this computer.
    pub method: Option<SandboxMethod>,
    /// Why they cannot.
    pub unavailable: Option<String>,
    /// Whether the network of commands can be cut on this computer.
    pub network: bool,
    pub engines: Vec<SandboxEngine>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum DelegationMode {
    #[default]
    Subsession,
    Subagent,
}

/// The room one copy takes, by its id (or folder name, for a folder Henia does not know).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkspaceSize {
    pub workspace_id: String,
    /// The copy's folder, build output included.
    #[ts(type = "number")]
    pub bytes: u64,
    /// Build output in it that cleaning removes.
    #[ts(type = "number")]
    pub build_bytes: u64,
    /// The history Henia keeps next to a plain copy.
    #[ts(type = "number")]
    pub history_bytes: u64,
}

pub fn default_copy_skips() -> Vec<String> {
    [
        "node_modules",
        ".npm-cache",
        ".pnpm-store",
        "target",
        ".venv",
        "venv",
        "__pycache__",
        "dist",
        "build",
        ".next",
        ".gradle",
        ".cache",
    ]
    .map(String::from)
    .to_vec()
}

/// Where a subagent or subsession works.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum IsolationMode {
    /// In the parent's project folder, as the parent does.
    #[default]
    Shared,
    /// In a copy of its own: a git worktree on a new branch, or a plain copy of a folder
    /// that is not a git repository.
    Isolated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceKind {
    /// A git worktree on the branch `henia/<id>`.
    GitWorktree,
    /// A plain copy, with its history in a git folder of Henia's own outside the copy.
    Copy,
}

/// An isolated copy of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Workspace {
    pub id: String,
    pub kind: WorkspaceKind,
    /// The project folder it was made from.
    pub origin_path: String,
    /// The project folder inside the copy: where its session works.
    pub path: String,
    /// Git worktrees: the branch.
    pub branch: Option<String>,
    /// The commit the copy started from.
    pub base_commit: String,
    /// The session that made it.
    pub owner_session_id: String,
    /// The session working in it.
    pub session_id: Option<String>,
    pub attempt_group_id: Option<String>,
    pub label: String,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number | null")]
    pub applied_at: Option<u64>,
    /// The state of the copy that was applied last.
    pub applied_commit: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkspaceStatus {
    pub workspace: Workspace,
    /// The folder is still there.
    pub exists: bool,
    /// It holds changes the main folder does not have yet: deleting it loses them.
    pub unapplied: bool,
    /// Files changed against where it started.
    pub changed_files: u32,
    /// Left over: its session or folder is gone, or Henia does not know the folder.
    pub orphan: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DiffFile {
    pub path: String,
    pub change: FileChange,
    /// `None` for a binary file.
    pub insertions: Option<u32>,
    pub deletions: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WorkspaceDiff {
    pub workspace_id: String,
    pub files: Vec<DiffFile>,
    pub insertions: u32,
    pub deletions: u32,
    /// The unified diff, cut at a size a screen can show.
    pub patch: String,
    pub truncated: bool,
}

/// What applying a copy did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApplyOutcome {
    /// Files written into the main folder. `conflicts` were written with conflict markers
    /// (only with `with_conflicts`); `skipped` changed in the main folder while applying
    /// and were left as they are.
    Applied {
        files: Vec<String>,
        conflicts: Vec<String>,
        skipped: Vec<String>,
    },
    /// Nothing was written: these files changed on both sides in ways that do not merge.
    Conflicts { files: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CheckResult {
    pub command: String,
    pub passed: bool,
    pub exit_code: Option<i32>,
    /// The end of the output.
    pub output: String,
    #[ts(type = "number")]
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    Running,
    Checking,
    Done,
    Failed,
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Attempt {
    pub workspace_id: String,
    pub session_id: String,
    pub label: String,
    pub state: AttemptState,
    /// The engine and model, as shown to the user.
    pub engine: String,
    /// The attempt's final answer, or why it has none.
    pub report: Option<String>,
    pub diff: Option<WorkspaceDiff>,
    pub check: Option<CheckResult>,
    pub cost_usd: f64,
    #[ts(type = "number")]
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttemptGroup {
    pub id: String,
    /// The session the attempts were started from.
    pub session_id: String,
    pub task: String,
    pub check_command: Option<String>,
    pub delete_others: bool,
    pub attempts: Vec<Attempt>,
    /// The copy that was applied.
    pub applied: Option<String>,
    /// Discarded: every copy deleted.
    pub closed: bool,
    #[ts(type = "number")]
    pub created_at: u64,
}

/// A kind of subagent: what it is told, what it runs on and what it may use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentType {
    pub name: String,
    pub description: String,
    /// Added before the task given to the subagent.
    pub instructions: String,
    /// `None` uses the subagent default.
    pub target: Option<RunTarget>,
    /// Tool names it may use with Henia's engine. `None`: the parent's tools.
    pub tools: Option<Vec<String>>,
    /// Runs in plan mode whatever the parent's mode.
    pub read_only: bool,
    pub builtin: bool,
}

/// Where a cost figure comes from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum CostSource {
    /// The provider said what the request cost.
    Provider,
    /// Computed from the model's listed prices.
    Prices,
    /// The external agent reported it.
    Agent,
    /// Not known: no price and no report. Never counted as zero.
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageRecord {
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub at: u64,
    pub session_id: String,
    /// `provider:<id>` or `agent:<id>`.
    pub engine: String,
    pub model: Option<String>,
    pub input_tokens: u32,
    pub output_tokens: u32,
    /// Part of `output_tokens`.
    pub reasoning_tokens: u32,
    /// Part of `input_tokens`.
    pub cached_tokens: u32,
    pub cost_usd: Option<f64>,
    pub cost_source: CostSource,
    /// Requests started by a schedule.
    #[serde(default)]
    pub schedule_id: Option<String>,
    /// What the request was for besides the conversation: `auto judge` or
    /// `image generation`. `None` is the conversation itself.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub purpose: Option<String>,
    /// Prompt tokens written to the provider's cache.
    #[serde(default)]
    pub cache_write_tokens: u32,
    /// What the cache took off the price of this request, from the model's prices.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cache_saved_usd: Option<f64>,
    /// Budget routing sent this step to the cheaper model: what the strong one would
    /// have cost.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub routed_saved_usd: Option<f64>,
    /// The external agent's conversation. Unset in records from before 0.1.71.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub conversation: Option<String>,
    /// What that whole conversation had cost by then, as the agent reported it.
    /// `cost_usd` is only what was added since the record before.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub conversation_usd: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageTotals {
    pub requests: u32,
    #[ts(type = "number")]
    pub input_tokens: u64,
    #[ts(type = "number")]
    pub output_tokens: u64,
    #[ts(type = "number")]
    pub reasoning_tokens: u64,
    #[ts(type = "number")]
    pub cached_tokens: u64,
    /// Sum of the known costs.
    pub cost_usd: f64,
    /// Requests whose cost is unknown: `cost_usd` leaves them out.
    pub unknown_cost_requests: u32,
    #[serde(default)]
    #[ts(type = "number")]
    pub cache_write_tokens: u64,
    /// Saved by the prompt cache.
    #[serde(default)]
    pub cache_saved_usd: f64,
    /// Saved by budget routing.
    #[serde(default)]
    pub routed_saved_usd: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageGroup {
    pub key: String,
    /// A readable name: session title, provider name, model name.
    pub label: Option<String>,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageReport {
    pub total: UsageTotals,
    /// One row per session in scope: the session itself and each subsession and subagent.
    pub by_session: Vec<UsageGroup>,
    pub by_engine: Vec<UsageGroup>,
    pub by_model: Vec<UsageGroup>,
    /// `YYYY-MM-DD`, local time, newest first.
    pub by_day: Vec<UsageGroup>,
    /// `YYYY-MM`, newest first.
    pub by_month: Vec<UsageGroup>,
    /// Requests started by schedules, one row per schedule.
    #[serde(default)]
    pub by_schedule: Vec<UsageGroup>,
    /// One row per purpose: `chat`, `auto judge`, `image generation`.
    #[serde(default)]
    pub by_purpose: Vec<UsageGroup>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderLimits {
    pub provider_id: String,
    pub balance_usd: Option<f64>,
    /// Venice's own unit.
    pub balance_diem: Option<f64>,
    pub requests_limit: Option<u64>,
    pub requests_remaining: Option<u64>,
    pub tokens_limit: Option<u64>,
    pub tokens_remaining: Option<u64>,
    /// When the request limit resets, as the provider sent it.
    pub requests_reset: Option<String>,
    pub tokens_reset: Option<String>,
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentLimits {
    pub agent_id: String,
    pub name: String,
    /// What the agent reports about its plan limits. Agents speaking ACP today report
    /// none, so this is `not_reported` unless an agent starts to.
    pub status: AgentLimitStatus,
    /// The last context fill the agent reported, in tokens.
    pub context_used: Option<u64>,
    pub context_size: Option<u64>,
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AgentLimitStatus {
    NotReported,
    Reported,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Limits {
    pub providers: Vec<ProviderLimits>,
    pub agents: Vec<AgentLimits>,
}

/// The engine of a session: Henia's own loop over an API provider, or an external agent
/// spoken to over the Agent Client Protocol.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EngineInfo {
    pub kind: EngineKind,
    /// External agent only.
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub prompt: PromptControl,
    /// Options the external agent reports (model, mode, reasoning level), in its order.
    pub options: Vec<AgentOption>,
    /// The external agent reports no model option: it picks the model itself.
    pub agent_picks_model: bool,
    /// External agent only, while long-term memory is connected: whether the agent got the
    /// memory server as tools. Henia never adds its instructions to an agent's prompt.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub memory: Option<AgentMemory>,
    /// External agent only: Henia's own tools (app eyes, layout check, waits, budget, merge
    /// queue, schedules, secrets) reach the agent as an MCP server.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub henia_tools: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AgentMemory {
    /// Memory is there as tools; the harness instructions are not added.
    ToolsOnly,
    /// The agent cannot take a remote MCP server from Henia.
    NotSupported,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryConsent {
    /// Not asked yet. Nothing is collected.
    #[default]
    Unset,
    On,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TelemetryStatus {
    pub consent: TelemetryConsent,
    /// Unix time in milliseconds of the user's last choice, `None` while not asked.
    #[serde(default)]
    #[ts(optional, type = "number | null")]
    pub decided_at: Option<u64>,
    /// Exists only while consent is `on`.
    pub install_id: Option<String>,
    /// Events waiting to be sent.
    pub pending: u32,
    /// Unix time in milliseconds of the last batch the server took.
    #[ts(type = "number | null")]
    pub last_sent_at: Option<u64>,
    /// The summary of past usage: not asked for, waiting for the first batch, or sent.
    #[serde(default)]
    pub past: TelemetryPast,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryPast {
    #[default]
    No,
    Wanted,
    Sent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SupportRequest {
    pub name: String,
    pub email: String,
    pub message: String,
    /// The versions of the Terms of Use and the Privacy Policy the user accepted.
    pub terms_version: String,
    pub privacy_version: String,
    pub images: Vec<SupportImage>,
    /// Ссылка на подготовленные байты, которые пользователь просмотрел и выбрал.
    #[serde(default)]
    #[ts(optional)]
    pub diagnostics_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SupportDiagnosticsPreview {
    pub id: String,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number")]
    pub expires_at: u64,
    pub bytes: u32,
    pub sha256: String,
    pub sources: Vec<SupportDiagnosticsSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpaceRuntimeUpdate {
    pub epoch: String,
    #[ts(type = "number")]
    pub revision: u64,
    pub state: SpaceRuntimeUpdateState,
    pub target_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub operation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub code: Option<SpaceRuntimeUpdateCode>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SpaceRuntimeUpdateState {
    Idle,
    Checking,
    Current,
    Staged,
    Deferred,
    Updated,
    Unsupported,
    Error,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum SpaceRuntimeUpdateCode {
    CleanupRequired,
    ReleaseUnavailable,
    Signature,
    Network,
    ConfigMissing,
    LegacyRunning,
    Busy,
    Ambiguous,
    Download,
    Compatibility,
    Readiness,
    Identity,
    Cancelled,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SupportDiagnosticsSource {
    pub kind: SupportDiagnosticsKind,
    pub status: SupportDiagnosticsStatus,
    pub records: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SupportDiagnosticsKind {
    Desktop,
    Office,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SupportDiagnosticsStatus {
    Ready,
    Unavailable,
    Unsupported,
    Truncated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SupportImage {
    pub name: String,
    /// The file, base64.
    pub data: String,
}

/// How a message to support went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum SupportOutcome {
    Sent {
        id: String,
    },
    /// A field the core or the server refused: `name`, `email`, `message`, `image` or
    /// another the server names.
    Invalid {
        field: String,
        error: String,
    },
    TooLarge,
    TooMany,
    Unreachable,
    Failed {
        status: u16,
    },
}

/// A value of a UI event, checked against the schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(untagged)]
pub enum TelemetryValue {
    Bool(bool),
    Int(#[ts(type = "number")] u64),
    Text(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TelemetryContext {
    /// Interface language, such as `en`.
    pub locale: Option<String>,
    /// `stable` or `beta`.
    pub channel: Option<String>,
    /// `dark`, `light` or `system`.
    pub theme: Option<String>,
    pub close_to_tray: Option<bool>,
    pub auto_update: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TelemetrySent {
    /// Each pending event as the JSON it will be sent as.
    pub pending: Vec<String>,
    /// The last batches, newest first.
    pub batches: Vec<TelemetryBatch>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TelemetryBatch {
    #[ts(type = "number")]
    pub at: u64,
    pub url: String,
    /// The request body byte for byte.
    pub body: String,
    /// The HTTP status, `None` when the server could not be reached.
    pub status: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MemoryState {
    Off,
    /// Waiting for the sign-in in the browser, or connecting.
    SigningIn,
    Connected,
    /// The sign-in is no longer valid: reconnect to sign in again.
    Expired,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryStatus {
    pub state: MemoryState,
    pub error: Option<String>,
    /// The memory server's address.
    pub url: String,
    /// While signing in: the page opened in the browser.
    pub sign_in_url: Option<String>,
    /// The tools as the agent sees them.
    pub tools: Vec<McpTool>,
    /// The text of the "Long-term memory" block, and the built-in one.
    pub prompt: String,
    pub default_prompt: String,
    /// The block goes into the system message while memory is connected.
    pub in_prompt: bool,
    /// The records the plan holds and its limit, as the server last reported them. Absent
    /// while memory is not connected or the server has no `memory_usage` tool.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub usage: Option<MemoryUsage>,
}

/// What the memory server's `memory_usage` tool reports, or what a refused save said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemoryUsage {
    #[serde(default)]
    pub plan: Option<String>,
    /// The plan as the user knows it, such as "Free".
    #[serde(default)]
    pub plan_name: Option<String>,
    #[serde(default)]
    #[ts(type = "number")]
    pub records_used: u64,
    /// `None`: no limit.
    #[serde(default)]
    #[ts(type = "number | null")]
    pub records_limit: Option<u64>,
    /// The share of the limit from which the user is warned, 0.8 when the server says nothing.
    #[serde(default = "default_warn_at")]
    pub warn_at: f64,
    /// New records are not saved.
    #[serde(default)]
    pub over_limit: bool,
    /// Where a bigger plan is bought.
    #[serde(default)]
    pub upgrade_url: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

fn default_warn_at() -> f64 {
    0.8
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    #[default]
    Henia,
    Agent,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PromptControl {
    /// The system prompt is shown in full and edited in Henia (`GetSystemPrompt`).
    #[default]
    VisibleInHenia,
    /// The external harness builds its own system prompt. Henia does not see it.
    ManagedByAgent,
}

/// A selector an external agent offers, such as its model or mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentOption {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    /// `model`, `mode`, `thought_level`, `model_config` or the agent's own.
    pub category: Option<String>,
    pub current: String,
    pub values: Vec<AgentOptionValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentOptionValue {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

/// Category of a tool call, as ACP names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallKind {
    Read,
    Edit,
    Delete,
    Move,
    Search,
    Execute,
    Think,
    Fetch,
    SwitchMode,
    Other,
}

/// Everything a client needs to draw a session after connecting.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionSnapshot {
    pub info: SessionInfo,
    pub messages: Vec<Message>,
    /// The assistant message being streamed right now, if any.
    pub streaming: Option<Message>,
    pub plan: Vec<PlanItem>,
    pub queued: Vec<QueuedInput>,
    pub pending_permission: Option<PermissionRequest>,
    /// Questions of `ask_owner` still without an answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<OwnerQuestion>>", optional)]
    pub questions: Vec<OwnerQuestion>,
    /// Stored events in order, without streaming fragments (text, reasoning, tool output).
    /// With `messages` they let a client redraw the whole session after reconnecting.
    pub history: Vec<TimedEvent>,
    /// Places in the conversation with more than one branch.
    #[serde(default)]
    pub forks: Vec<Fork>,
}

/// An event as it was stored, with the time it happened.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TimedEvent {
    /// Unix time in milliseconds.
    #[ts(type = "number")]
    pub at: u64,
    pub event: Event,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReviewComment {
    pub id: String,
    pub frame_path: String,
    pub url: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub selector: Option<String>,
    pub rect: Option<UiRect>,
    pub x: f64,
    pub y: f64,
    pub comment: String,
    pub resolved: bool,
    #[serde(default)]
    pub submitted: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReviewDraft {
    pub comments: Vec<ReviewComment>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReviewTarget {
    pub selector: String,
    pub rect: Option<UiRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReviewScreen {
    pub frame_path: String,
    pub url: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub targets: Vec<ReviewTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageOrigin {
    User,
    ChildReport {
        child_session_id: String,
        title: String,
        status: SessionState,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Message {
    /// Set by the core, never accepted from SendMessage. Missing on legacy records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin: Option<MessageOrigin>,
    pub id: String,
    pub role: Role,
    pub text: String,
    /// Assistant only: reasoning shown to the user, never sent back to the model.
    pub reasoning: String,
    /// Assistant only.
    pub tool_calls: Vec<ToolCall>,
    /// Tool only: the call this message answers.
    pub tool_call_id: Option<String>,
    /// Tool only.
    pub tool_result: Option<ToolResult>,
    pub is_error: bool,
    /// Tool only: the output was dropped from the model context.
    pub trimmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON arguments as sent by the model.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolResult {
    Text {
        text: String,
    },
    Diff {
        path: String,
        /// Unified diff.
        diff: String,
    },
    Command {
        output: String,
        /// `None` when the process was killed.
        exit_code: Option<i32>,
        timed_out: bool,
        truncated: bool,
    },
    /// Generated images, for a grid.
    Images {
        images: Vec<GeneratedImage>,
        /// The request as sent, key masked.
        #[serde(default)]
        request: Option<RawRequest>,
    },
    Videos {
        videos: Vec<GeneratedVideo>,
        images: Vec<GeneratedImage>,
        text: String,
    },
    /// A file read, created or overwritten, for the file widget. From Henia's tools and
    /// from external agents alike.
    File {
        path: String,
        action: FileAction,
        #[ts(type = "number")]
        size: u64,
        mime: String,
        /// The start of a text file. `None` for binary files and for files that by their
        /// name hold secrets (`secret` is then true).
        preview: Option<String>,
        secret: bool,
        /// Created or overwritten: the change as a unified diff, unless `secret`.
        diff: Option<String>,
        /// What the model reads: the whole text it asked for, or what changed.
        text: String,
    },
    /// What a browser tool saw: the page and a frame of it, with the point clicked.
    Browser {
        url: String,
        title: String,
        /// A PNG of the page as the tool left it.
        frame_path: Option<String>,
        width: u32,
        height: u32,
        click: Option<BrowserPoint>,
        /// `read_text`: the page's text.
        text: Option<String>,
    },
    /// What `app_open`, `app_view` and `app_act` saw: the user's app as it runs, at a
    /// window size and in a color scheme, with an outline of its elements.
    AppView {
        url: String,
        title: String,
        /// A PNG of the app as the tool left it.
        frame_path: Option<String>,
        width: u32,
        height: u32,
        theme: AppTheme,
        locale: Option<String>,
        click: Option<BrowserPoint>,
        /// The elements with their selectors and boxes, as the model reads them.
        outline: String,
        /// The platform and device of a native app; none for a web page.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        target: Option<AppTarget>,
    },
    /// What `ui_check` measured: a shot for each size and theme, and the problems found.
    UiCheck {
        url: String,
        shots: Vec<UiShot>,
        findings: Vec<UiFinding>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[ts(optional = nullable)]
        target: Option<AppTarget>,
    },
    /// What a serial port said: the lines read or written, with numbers for the plotter.
    Serial {
        port: String,
        baud: u32,
        lines: Vec<SerialLine>,
        #[ts(optional = nullable)]
        note: Option<String>,
    },
    /// Camera shots the user allowed.
    Capture {
        camera: String,
        shots: Vec<CaptureShot>,
    },
    /// MQTT messages received or sent, and the topics seen.
    Mqtt {
        broker: String,
        messages: Vec<MqttMessage>,
        topics: Vec<String>,
        #[ts(optional = nullable)]
        note: Option<String>,
    },
    /// A firmware simulator: its serial output and a shot of the circuit when there is one.
    Simulator {
        simulator: SimulatorKind,
        state: SimulatorState,
        /// The project or target simulated.
        title: String,
        output: String,
        #[ts(optional = nullable)]
        screenshot: Option<String>,
        #[ts(optional = nullable)]
        process_id: Option<u32>,
        #[ts(optional = nullable)]
        exit_code: Option<i32>,
    },
    /// What `visual_baseline` captured or `visual_compare` found, screen by screen.
    Visual {
        mode: VisualMode,
        /// Names the run whose shots `AcceptVisual` takes.
        run_id: String,
        /// The project the baselines belong to (the original, for a copy).
        project: String,
        /// The baselines are kept in the repository, in `.henia/baselines`.
        in_repo: bool,
        screens: Vec<VisualScreen>,
    },
    /// What `app_logs` read: console messages, uncaught exceptions and failed or slow
    /// requests of the open app. Never a request or response body.
    AppLogs {
        url: Option<String>,
        entries: Vec<AppLogEntry>,
        /// Matching entries, before the limit.
        total: u32,
    },
}

/// What runs the app the agent looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AppPlatform {
    Web,
    Android,
    Ios,
    Macos,
    Windows,
    Linux,
}

/// The platform, device and app of a native app the agent looks at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AppTarget {
    pub platform: AppPlatform,
    /// The device model or the window's owner: `Pixel 8`, `iPhone 16`, `Notepad`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub device: Option<String>,
    /// An emulator or a simulator, not a real device.
    #[serde(default)]
    pub virtual_device: bool,
    /// The system version: `Android 15`, `iOS 18.2`, `Windows 11`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub os: Option<String>,
    /// The app: package, bundle id, process or window title.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub app: Option<String>,
    /// The tree comes from the Flutter inspector rather than the platform.
    #[serde(default)]
    pub flutter: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AppTheme {
    #[default]
    Light,
    Dark,
}

/// One size and theme `ui_check` looked at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UiShot {
    pub frame_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub theme: AppTheme,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum UiRule {
    /// Text whose cap height is not centered on the icon next to it.
    IconText,
    /// An element cut by a container that hides its overflow, or by the window.
    Clipped,
    /// The page scrolls sideways.
    PageScroll,
    /// A container holds more than it shows and cannot scroll.
    NoScroll,
    /// A box drawn with a border or background and nothing in it.
    EmptyBox,
    /// Text below the WCAG AA contrast.
    Contrast,
    /// A control smaller than 24 px with no room around it.
    TapTarget,
    /// A control covered by another control.
    Overlap,
    /// Text cut off with no ellipsis and no tooltip.
    TextCut,
    /// A grid with an empty item that takes a row, or a hole that breaks its rows.
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum UiSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UiRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One problem `ui_check` measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UiFinding {
    pub rule: UiRule,
    pub severity: UiSeverity,
    pub selector: String,
    /// The measured value of the first shot it was found in, the same in every language:
    /// `1.5px`, `3.1:1`, `20x18px`.
    pub measure: String,
    /// What is wrong, for the model.
    pub reason: String,
    /// The shots it was found in, as indexes into `shots`.
    pub shots: Vec<u32>,
    /// The element's box in each of those shots, in page pixels.
    pub rects: Vec<UiRect>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PermissionRule {
    pub project_path: String,
    pub rule: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AppInfo {
    pub core_version: String,
    pub protocol_version: u32,
    pub data_path: String,
    pub portable: bool,
    /// `windows`, `macos` or `linux`.
    pub os: String,
    /// Agent programs found on this computer, with their versions.
    pub harnesses: Vec<HarnessInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HarnessInfo {
    pub id: String,
    pub name: String,
    pub executable: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ComputerUseStatus {
    /// Windows only. Elsewhere `reason` says why.
    pub supported: bool,
    pub enabled: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum FileAction {
    Read,
    Created,
    Overwritten,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum BrowserControl {
    #[default]
    Agent,
    Human,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserStatus {
    pub running: bool,
    /// The Chrome, Edge or Chromium found or downloaded, if any.
    pub executable: Option<String>,
    pub url: Option<String>,
    pub control: BrowserControl,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BrowserInput {
    Navigate {
        url: String,
    },
    Click {
        x: f64,
        y: f64,
    },
    Scroll {
        x: f64,
        y: f64,
        delta_y: f64,
    },
    /// Text typed into the focused field.
    Text {
        text: String,
    },
    /// A key such as `Enter`, `Backspace` or `Tab`.
    Key {
        key: String,
    },
    Back,
    Reload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BrowserSite {
    pub origin: String,
    pub allowed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GeneratedImage {
    /// Where the file was saved.
    pub path: String,
    pub provider_id: String,
    pub model: String,
    pub width: u32,
    pub height: u32,
    /// `webp`, `png` or `jpeg`.
    pub format: String,
    /// How long the request took, for the whole set.
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    /// The cost of this image in USD, when the provider or the price list says.
    pub cost_usd: Option<f64>,
    /// The provider blurred it (Venice's `x-venice-is-blurred`).
    #[serde(default)]
    pub blurred: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GeneratedVideo {
    /// A saved local path or an HTTP(S) URL returned by the agent.
    pub path: String,
    pub mime: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Look {
    /// "dark" or "light".
    pub theme: String,
    /// Background ids of the two themes.
    pub dark: String,
    pub light: String,
    /// Colours of the user's own messages in the two themes; an older computer sends none.
    #[serde(default)]
    #[ts(optional)]
    pub bubble_dark: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub bubble_light: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NetworkSettings {
    /// Listen on the local network. Off unless the user turns it on.
    pub enabled: bool,
    pub port: u16,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            port: 47821,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Pairing {
    /// Six digits, valid once.
    pub code: String,
    /// The address with the code, for a QR code. `None` while Henia does not listen.
    pub url: Option<String>,
    #[ts(type = "number")]
    pub expires_at: u64,
}

/// A paired phone or other network client. Its token is kept only as a hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Device {
    pub id: String,
    pub name: String,
    #[ts(type = "number")]
    pub paired_at: u64,
    #[ts(type = "number | null")]
    pub last_seen: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GenerationSettings {
    /// A provider with the generation role. Without both, `generate_image` suggests handing
    /// the work to an external agent.
    pub provider_id: Option<String>,
    pub model: Option<String>,
    /// Venice's `safe_mode`, which blurs some images. `None` is Venice's default, on. The
    /// value is always sent, so the request shows it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub venice_safe_mode: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanItem {
    pub content: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QueuedInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub origin: Option<MessageOrigin>,
    pub queue_id: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PermissionKind {
    Edit,
    Command,
    /// Reading a path outside the project.
    ReadOutside,
    /// Calling a tool from an MCP server. `command` names it; "always" allows that tool.
    Tool,
    /// The agent opening a site in the embedded browser. `command` is the site's origin;
    /// "always" allows that site, deny refuses it this time.
    Site,
    /// The agent fetching a page or searching the web. `command` is the address or the
    /// query; "always" allows that tool in the project.
    Internet,
    /// An edit outside the session's task scope. `scope` says how; "always" widens the scope.
    Scope,
    /// The agent using secrets from the vault in a call. `secret` names them; "always"
    /// allows them for the rest of the session, never outside their allowed scope.
    Secret,
    /// The next request goes over the session's hard budget. `command` is the budget.
    Budget,
    /// Hardware: writing to a serial port, flashing a board, a camera shot, starting a
    /// simulator. `command` says what; "always" allows it for the rest of the session.
    Hardware,
    /// The agent saving a standing requirement of the project, which later sessions get in
    /// their instructions. `command` is its text.
    Promise,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum McpTransport {
    /// A program speaking MCP on its standard input and output.
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<String>,
    },
    /// Streamable HTTP.
    Http { url: String },
    /// The older HTTP with server-sent events, still the only one of some servers.
    Sse { url: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum McpStatus {
    Disabled,
    Connecting,
    Connected,
    /// The server wants an OAuth sign-in (`McpLogin`).
    NeedsLogin,
    Failed,
}

/// A secret a server gets: an environment variable of a stdio server, a header of an HTTP
/// one. Values are kept in the system keyring (in `data` when portable) and never sent back.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpSecret {
    pub name: String,
    /// `None` keeps the stored value.
    pub value: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpServerInput {
    /// `None` adds a server.
    pub id: Option<String>,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    /// The full list: names left out are removed.
    pub secrets: Vec<McpSecret>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpServer {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: McpTransport,
    /// Names only, never values.
    pub secret_names: Vec<String>,
    pub status: McpStatus,
    pub error: Option<String>,
    /// The server asks for OAuth, and whether Henia holds a sign-in for it.
    pub oauth: bool,
    pub signed_in: bool,
    pub tools: u32,
    pub resources: u32,
    pub prompts: u32,
    /// Where it was imported from, if it was.
    pub imported_from: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpTool {
    /// The name the server uses.
    pub name: String,
    /// The name the model sees: `mcp__<server>__<tool>`.
    pub full_name: String,
    pub description: String,
    /// The server says the tool only reads.
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpResource {
    pub uri: String,
    pub name: String,
    pub description: Option<String>,
    pub mime_type: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpPrompt {
    pub name: String,
    pub description: Option<String>,
    pub arguments: Vec<McpPromptArgument>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct McpPromptArgument {
    pub name: String,
    pub description: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PermissionRequest {
    pub request_id: String,
    pub call_id: String,
    pub tool: String,
    pub kind: PermissionKind,
    pub command: Option<String>,
    pub path: Option<String>,
    /// All known file paths of an external agent's action, in its original order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<_>", optional)]
    pub paths: Vec<String>,
    /// The agent omitted or malformed some file paths; the known list is not complete.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub paths_incomplete: bool,
    /// Whether `AllowAlways` has a lasting effect for this request. For an external agent
    /// the agent itself remembers the choice and decides its scope.
    pub can_always: bool,
    /// What the action does, as worded by an external agent. Show it as the agent's text.
    #[serde(default)]
    pub title: Option<String>,
    /// For `Scope`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub scope: Option<ScopeBreach>,
    /// For `Secret`.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub secret: Option<SecretUse>,
    /// For a command that deletes folders: what would go.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub removal: Option<RemovalPreview>,
}

/// What a recursive deletion would take with it, worked out before it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemovalPreview {
    /// What the command names, as found on disk.
    pub targets: Vec<String>,
    #[ts(type = "number")]
    pub files: u64,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Files git cannot bring back: untracked, ignored, changed or outside a repository.
    #[ts(type = "number")]
    pub unrecoverable: u64,
    /// Folder links (junctions, symlinks) that lead out of what is deleted.
    pub links: Vec<RemovalLink>,
    /// A git repository goes with its history.
    pub history: bool,
    /// Some of what the command deletes could not be worked out.
    pub unknown: bool,
    /// Too much to count: there is at least this much.
    pub truncated: bool,
    /// A command that goes through links could not be looked through to the end.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub unchecked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemovalLink {
    pub path: String,
    pub target: String,
    /// The command goes through the link and deletes what is behind it.
    pub followed: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type")]
pub enum PermissionDecision {
    AllowOnce,
    /// Commands: remember a prefix rule for the project (the first two words unless
    /// `prefix` is given). Edits inside the project: switch the session to `accept_edits`.
    AllowAlways {
        prefix: Option<String>,
    },
    Deny,
    /// Run this command instead of the requested one.
    Modify {
        command: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Venice,
    Openrouter,
    Openai,
    /// Anthropic, over its Messages API.
    Anthropic,
    OpenaiCompatible,
}

/// What a provider is used for. Only `chat` is implemented: image and video
/// generation providers will use `generation`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRole {
    #[default]
    Chat,
    Generation,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderInput {
    /// `None` creates a provider.
    pub id: Option<String>,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    /// `None` keeps the stored key, an empty string removes it.
    pub api_key: Option<String>,
    #[serde(default)]
    pub role: ProviderRole,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub kind: ProviderKind,
    pub base_url: String,
    pub has_api_key: bool,
    /// JSON that Henia adds to every chat request for this kind of provider.
    /// For Venice it switches off the provider's own hidden system prompt.
    pub extra_body: Option<String>,
    pub role: ProviderRole,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderPreset {
    pub kind: ProviderKind,
    pub name: String,
    /// Empty for a custom OpenAI-compatible address.
    pub base_url: String,
    pub needs_api_key: bool,
    /// Where to get a key.
    pub key_url: Option<String>,
    pub extra_body: Option<String>,
    /// Limits worth knowing before choosing this preset.
    pub note: Option<String>,
}

/// The models of a provider as last loaded, with the user's choice.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelCatalog {
    pub provider_id: String,
    pub models: Vec<CatalogModel>,
    /// Unix time in milliseconds, `None` if never loaded.
    #[ts(type = "number | null")]
    pub fetched_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CatalogModel {
    pub info: ModelInfo,
    pub enabled: bool,
    /// Appeared in the last load and was not there before.
    pub is_new: bool,
    /// Was there before and is missing from the last load.
    pub removed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentInfo {
    /// The id in the ACP registry when the agent is listed there.
    pub id: String,
    pub name: String,
    pub status: AgentStatus,
    /// The agent's own CLI, as found on this machine.
    pub executable: Option<String>,
    pub version: Option<String>,
    /// How Henia starts it to speak ACP.
    pub acp: AcpSupport,
    /// The full command line Henia runs, when it can run it.
    pub launch: Option<String>,
    /// Shown before `InstallAgent` runs it.
    pub install_command: Option<String>,
    /// Signing in happens in the agent's own CLI. Henia never touches its credentials.
    pub login_hint: Option<String>,
    /// Whether the agent's own CLI reports a signed-in account. `None` when Henia cannot
    /// tell without spending tokens.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub signed_in: Option<bool>,
    /// Henia can run the agent's own sign-in in the background (`StartAgentSignIn`).
    #[serde(default)]
    pub can_sign_in: bool,
}

/// An agent's own sign-in, run by Henia in the background. Henia shows what the CLI asks
/// for: a page to open, a code to enter there, or a code to paste back. The CLI keeps the
/// credentials; Henia never sees them.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentSignIn {
    pub agent_id: String,
    pub agent_name: String,
    pub state: AgentSignInState,
    /// The page where the user signs in.
    #[ts(optional = nullable)]
    pub url: Option<String>,
    /// A one-time code the user types on that page.
    #[ts(optional = nullable)]
    pub code: Option<String>,
    /// The CLI waits for a code the page shows, pasted back with `SendAgentSignInCode`.
    pub asks_for_code: bool,
    /// Why it failed, or the CLI's last words.
    #[ts(optional = nullable)]
    pub message: Option<String>,
    /// The last lines the CLI printed, without colors.
    pub output: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AgentSignInState {
    Running,
    /// The CLI finished and reports a signed-in account.
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AgentStatus {
    /// Henia can start it.
    Ready,
    /// The CLI is installed but speaks ACP only through an adapter that is not installed.
    NeedsAdapter,
    /// Known agent, CLI not found.
    NotInstalled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AcpSupport {
    /// The CLI speaks ACP itself.
    Native,
    /// Through an adapter program.
    Adapter,
    /// A command chosen by the user.
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CustomAgent {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentRegistry {
    pub agents: Vec<RegistryAgent>,
    /// Unix time in milliseconds of the cached copy, `None` if never downloaded.
    #[ts(type = "number | null")]
    pub fetched_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub repository: Option<String>,
    pub icon: Option<String>,
    /// `npx`, `uvx` or `binary`.
    pub distribution: Vec<String>,
    /// The command `InstallAgent` runs, when Henia can install it (npm packages).
    pub install_command: Option<String>,
    pub installed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InventoryItem {
    /// `claude`, `codex`, `gemini` or `project`.
    pub source: String,
    pub kind: InventoryKind,
    pub path: String,
    pub entries: Vec<InventoryEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum InventoryKind {
    Skills,
    McpServers,
    Instructions,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct InventoryEntry {
    pub name: String,
    /// MCP servers: what the server needs that an import cannot bring, such as a sign-in
    /// in Henia (OAuth tokens of other programs are never copied).
    #[serde(default)]
    pub note: Option<String>,
    /// A skill's description, an MCP server's program or host, an instruction file's size.
    pub detail: Option<String>,
    /// Names of environment variables and headers. Their values are never read out.
    pub secret_names: Vec<String>,
}

/// One entry of the inventory to bring over: the item's `source`, `kind` and `path` and
/// the entry's `name`.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportChoice {
    pub source: String,
    pub kind: InventoryKind,
    pub path: String,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ImportOutcome {
    Imported,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ImportResult {
    pub choice: ImportChoice,
    pub outcome: ImportOutcome,
    /// Why it was skipped or failed, or what is left to do (for example sign in).
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SkillSource {
    /// Henia's own skills folder in the data folder.
    Henia,
    /// `.henia/skills` or `.agents/skills` of the project.
    Project,
    /// Brought over by an import, kept in Henia's skills folder.
    Imported,
    /// Available in a local CLI or plugin installation, without copying it into Henia.
    External,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Skill {
    /// `<source>:<name>`.
    pub id: String,
    pub name: String,
    pub description: String,
    pub source: SkillSource,
    pub path: String,
    pub enabled: bool,
    /// Rough size of the full `SKILL.md` in tokens, what `load_skill` adds to the context.
    pub tokens: u32,
    /// Other files in the skill's folder.
    pub files: u32,
    /// Imported skills: where from.
    pub imported_from: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelInfo {
    pub id: String,
    pub name: Option<String>,
    pub context_length: Option<u32>,
    pub max_completion_tokens: Option<u32>,
    pub supports_tools: Option<bool>,
    pub supports_vision: Option<bool>,
    pub supports_reasoning: Option<bool>,
    /// USD per million tokens.
    pub input_usd: Option<f64>,
    pub output_usd: Option<f64>,
    pub uncensored: Option<bool>,
    /// USD per million prompt tokens read from the cache, and written to it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cache_read_usd: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cache_write_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Usage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    /// Part of `completion_tokens`.
    pub reasoning_tokens: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PromptBlock {
    /// `base`, `project` or `environment`.
    pub id: String,
    pub title: String,
    /// File the block was read from.
    pub source: Option<String>,
    pub text: String,
}

/// The system message exactly as it goes to the model: `text` is the blocks joined
/// by a blank line, nothing else is added.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SystemPromptView {
    pub blocks: Vec<PromptBlock>,
    pub text: String,
    /// Rough estimate (characters / 4).
    pub token_estimate: u32,
    pub sha256: String,
    /// Hash of the system message in the last request of this session.
    pub last_sent_sha256: Option<String>,
}

/// The last HTTP request sent to the provider, with the API key masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RawRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Pretty-printed JSON body.
    pub body: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_paths_are_optional_for_legacy_records_and_roundtrip() {
        let legacy = serde_json::json!({
            "request_id":"r", "call_id":"c", "tool":"Native edit", "kind":"edit",
            "command":null, "path":"notes.txt", "can_always":false,
            "title":null, "scope":null, "secret":null
        });
        let mut request: PermissionRequest = serde_json::from_value(legacy.clone()).unwrap();
        assert!(request.paths.is_empty());
        assert!(!request.paths_incomplete);
        assert_eq!(serde_json::to_value(&request).unwrap(), legacy);
        request.paths = vec!["notes.txt".into(), "../other.txt".into()];
        request.paths_incomplete = true;
        let current = serde_json::to_value(&request).unwrap();
        assert_eq!(
            current["paths"],
            serde_json::json!(["notes.txt", "../other.txt"])
        );
        assert_eq!(current["paths_incomplete"], true);
        let recovered: PermissionRequest = serde_json::from_value(current.clone()).unwrap();
        assert_eq!(serde_json::to_value(recovered).unwrap(), current);
    }

    #[test]
    fn command_wire_format() {
        let msg: ClientMessage = serde_json::from_str(
            r#"{"id":7,"command":{"type":"SendMessage","session_id":"s","text":"hi"}}"#,
        )
        .unwrap();
        assert!(matches!(msg.command, Command::SendMessage { .. }));
        let out = serde_json::to_string(&ServerMessage::Response {
            id: 7,
            result: Some(ResponseData::Ok),
            error: None,
        })
        .unwrap();
        assert_eq!(
            out,
            r#"{"kind":"response","id":7,"result":{"type":"Ok"},"error":null}"#
        );
        let mode = serde_json::to_string(&PermissionMode::AcceptEdits).unwrap();
        assert_eq!(mode, r#""accept_edits""#);
    }
}

/// Remote access through a relay. See docs/remote.md.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteSettings {
    /// Keep a connection to the relay so paired phones can reach this computer. Off unless
    /// the user turns it on.
    pub enabled: bool,
    /// Where the relay and the phone app are, `https://app.henia.site` unless the user runs
    /// their own. Changing it drops the paired phones.
    pub relay_url: String,
    /// A quiet system notification each time a phone connects.
    pub notify_connect: bool,
}

pub const DEFAULT_RELAY_URL: &str = "https://app.henia.site";

impl Default for RemoteSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            relay_url: DEFAULT_RELAY_URL.to_string(),
            notify_connect: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteStatus {
    pub settings: RemoteSettings,
    /// Connected to the relay right now.
    pub online: bool,
    /// Why the last connection to the relay failed, while it keeps trying.
    pub error: Option<String>,
    pub devices: Vec<RemoteDevice>,
}

/// A phone paired for remote access. Henia keeps its public key, never a secret of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemoteDevice {
    pub id: String,
    pub name: String,
    #[ts(type = "number")]
    pub paired_at: u64,
    #[ts(type = "number | null")]
    pub last_seen: Option<u64>,
    /// Connected through the relay right now.
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RemotePairing {
    /// `<relay>/#pair=...`: the computer's id and key and a one-time secret, after `#` so
    /// they never reach a server. For a QR code.
    pub link: String,
    #[ts(type = "number")]
    pub expires_at: u64,
}

/// Cached machine load and this core's resource reservations. Measurements are bytes.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SystemLoad {
    #[ts(type = "number")]
    pub total_memory_bytes: u64,
    #[ts(type = "number")]
    pub available_memory_bytes: u64,
    pub cpu_percent: f32,
    pub logical_cpus: u32,
    #[ts(type = "number")]
    pub cli_memory_bytes: u64,
    #[ts(type = "number")]
    pub reserved_memory_bytes: u64,
    pub active_work: u32,
    #[ts(type = "number")]
    pub sampled_at: u64,
    pub admission_reason: Option<String>,
}

/// What a child process of Henia is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ProcessKind {
    Browser,
    Agent,
    Mcp,
    Terminal,
    Command,
    Other,
}

/// A child process Henia started and watches, counted with everything it started in turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProcessInfo {
    pub pid: u32,
    pub kind: ProcessKind,
    /// The program or server name, never its arguments (they can hold secrets).
    pub label: String,
    /// Resident memory of the whole tree.
    #[ts(type = "number")]
    pub memory_bytes: u64,
    /// Processes in the tree, this one included.
    pub processes: u32,
    #[ts(type = "number")]
    pub started_at: u64,
    /// The session that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_id: Option<String>,
    /// TCP ports the tree listens on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<_>", optional)]
    pub ports: Vec<u16>,
}

/// A process an earlier run of Henia left running. Found by Henia's own marker only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OrphanProcess {
    pub pid: u32,
    pub name: String,
    #[ts(type = "number")]
    pub memory_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SearchQuery {
    pub text: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub project_path: Option<String>,
    /// `henia` for Henia's own engine, else the id of an external agent.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub engine: Option<String>,
    /// Unix time in milliseconds.
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub from: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub to: Option<u64>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub limit: Option<u32>,
}

/// One message that matches a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SearchHit {
    pub session_id: String,
    pub title: String,
    pub project_path: String,
    /// `Henia`, or the name of the external agent.
    pub engine: String,
    pub message_id: String,
    /// A tool result: the call it answers, which the feed shows it under.
    #[serde(default)]
    pub call_id: Option<String>,
    pub role: Role,
    /// Text around the match. The matched parts are between U+0001 and U+0002.
    pub snippet: String,
    #[ts(type = "number")]
    pub at: u64,
}

/// A place where the conversation branches: after the message `anchor` (empty: at the
/// start) it went on in `count` ways.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Fork {
    pub anchor: String,
    /// The branch shown now, counted from 0.
    pub active: u32,
    pub count: u32,
    /// The first message of the branch shown now; the switcher goes next to it. Empty
    /// while that branch has no message yet.
    pub first_id: String,
}

/// All branches of one fork, the one shown now included.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ForkTails {
    pub anchor: String,
    pub active: u32,
    pub tails: Vec<Vec<Message>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum RewindMode {
    Code,
    Conversation,
    Both,
}

/// What a rollback to a message would do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RewindPreview {
    pub message_id: String,
    pub files: Vec<RewindFile>,
    /// Messages that leave the conversation (they stay in a branch).
    pub messages: u32,
}

/// One file a rollback changes, as it will be compared with now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RewindFile {
    /// Relative to the project.
    pub path: String,
    /// `added`: the file is gone and comes back; `deleted`: the agent created it.
    pub change: FileChange,
    pub added: u32,
    pub removed: u32,
    /// A short unified diff from now to the state it goes back to.
    pub diff: String,
    /// Changed since the agent last wrote it: by the user or another program.
    pub changed_by_hand: bool,
    /// Too large to have been kept: left as it is.
    pub too_large: bool,
}

/// Whose format a rule file is in. Henia reads all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum RuleFormat {
    /// AGENTS.md (Codex, Cursor, Copilot, Junie and others).
    Agents,
    Claude,
    Gemini,
    /// `.cursorrules`, legacy.
    CursorLegacy,
    /// `.cursor/rules/*.mdc`.
    Cursor,
    /// `.github/copilot-instructions.md`.
    Copilot,
    /// `.github/instructions/*.instructions.md`.
    CopilotPath,
    /// `.windsurfrules`, legacy.
    WindsurfLegacy,
    /// `.windsurf/rules/*` and `.devin/rules/*`.
    Windsurf,
    /// `.clinerules` as a file or a folder, `.cline/rules/`.
    Cline,
    /// `.roo/rules*/` and `.roorules`.
    Roo,
    /// Aider's CONVENTIONS.md.
    Conventions,
    /// `.junie/AGENTS.md` and `.junie/guidelines.md`.
    Junie,
}

/// When a rule goes to the model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum RuleActivation {
    /// In the system message.
    Always,
    /// With the first read or edit of a file that matches `globs`.
    Glob,
    /// Listed by its description; the agent loads it when it is relevant.
    OnRequest,
    /// Only when the user names it.
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    /// The user's own file for all projects.
    Global,
    Project,
    /// A file in a subfolder: it applies to that folder.
    Folder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RuleFile {
    /// Absolute.
    pub path: String,
    /// Relative to the project, or starting with `~` for a global file.
    pub display: String,
    pub format: RuleFormat,
    pub scope: RuleScope,
    pub activation: RuleActivation,
    pub globs: Vec<String>,
    pub description: Option<String>,
    pub tokens: u32,
    /// The user did not turn it off.
    pub enabled: bool,
    /// Why the rule does not go to the model although it is on: the same text is in another
    /// file, or it was imported into the base prompt.
    pub skipped: Option<String>,
    /// The beginning of the text.
    pub preview: String,
}

/// Whether a promise held when it was last checked. `Stale`: it passed, and there are
/// newer commits since.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PromiseStatus {
    Unchecked,
    Passed,
    Failed,
    Stale,
}

/// A standing requirement of a project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectPromise {
    pub id: u32,
    pub text: String,
    /// How to verify it: a command or a description.
    pub check: Option<String>,
    pub status: PromiseStatus,
    pub evidence: Option<String>,
    /// The commit the last check was made at.
    pub commit: Option<String>,
    #[ts(type = "number | null")]
    pub checked_at: Option<u64>,
}

/// What the agent and the user agreed about the project, as short lines.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectCard {
    pub description: String,
    #[serde(default)]
    pub conventions: Vec<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub decisions: Vec<String>,
    #[serde(default)]
    pub prohibitions: Vec<String>,
    /// Only a confirmed card goes into prompts.
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SpreadStatus {
    Create,
    Update,
    Unchanged,
    /// The Henia block in the file was edited by hand since Henia wrote it: nothing is written.
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpreadFile {
    /// Relative to the project.
    pub path: String,
    pub status: SpreadStatus,
    pub before: String,
    pub after: String,
    /// Of the file as the preview read it, empty when it does not exist.
    pub hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SpreadApply {
    pub path: String,
    pub hash: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeMode {
    /// The text goes into the system message, up to the token limit.
    Pinned,
    /// Listed; the agent reads it when needed.
    OnDemand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct KnowledgeItem {
    /// Relative to the project. A folder takes its text files.
    pub path: String,
    pub mode: KnowledgeMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProjectKnowledge {
    pub items: Vec<KnowledgeItem>,
    /// For all pinned text together.
    pub token_limit: u32,
}

impl Default for ProjectKnowledge {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            token_limit: 8000,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct KnowledgeEntry {
    pub path: String,
    pub mode: KnowledgeMode,
    pub tokens: u32,
    pub missing: bool,
    /// Pinned text cut at the limit.
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct KnowledgeView {
    pub knowledge: ProjectKnowledge,
    pub entries: Vec<KnowledgeEntry>,
    pub pinned_tokens: u32,
}

/// What a session may change. Going outside it asks the user.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskScope {
    /// Relative to the project, such as `src/**`. Empty: any file.
    #[serde(default)]
    pub globs: Vec<String>,
    /// Lines added and removed by edits, all together.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_changed_lines: Option<u32>,
    /// Counted by the core.
    #[serde(default)]
    pub changed_lines: u32,
}

/// Why an edit asks: outside the files of the scope, over its line limit, or both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ScopeBreach {
    pub outside: bool,
    /// Lines this edit changes.
    pub lines: u32,
    pub used: u32,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    /// Before a tool call. A failing hook refuses the call.
    BeforeTool,
    /// After a file was written or edited.
    AfterEdit,
    /// Before a command that runs `git commit`. A failing hook refuses it.
    BeforeCommit,
    /// When a turn ends. A failing hook's output goes back to the agent, which goes on.
    TurnEnd,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Hook {
    pub event: HookEvent,
    /// Runs in the project folder. Exit code 0 lets the action go on.
    pub command: String,
    #[serde(default = "default_hook_timeout")]
    pub timeout_secs: u32,
    /// Tool names, comma separated, for `before_tool`. Empty: every tool.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub matcher: Option<String>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn default_hook_timeout() -> u32 {
    60
}

fn enabled_by_default() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HookPreset {
    /// `format` or `tests`; the interface names it.
    pub id: String,
    pub hook: Hook,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HooksView {
    pub settings: Vec<Hook>,
    /// From `.henia/hooks.json`.
    pub file: Vec<Hook>,
    pub file_path: String,
    /// Of the file's text, for `TrustProjectHooks`.
    pub file_hash: Option<String>,
    pub file_error: Option<String>,
    /// The file's hooks run only while this is true.
    pub trusted: bool,
    pub presets: Vec<HookPreset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ResponseStyle {
    pub id: String,
    /// Empty for a built-in style: the interface names it by its id.
    pub name: String,
    pub instructions: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StyleSettings {
    /// The style of sessions that pick none. `None`: no style block.
    pub default: Option<String>,
    pub custom: Vec<ResponseStyle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct StylesView {
    pub settings: StyleSettings,
    pub builtin: Vec<ResponseStyle>,
}

/// A lane of subagents on one engine (`provider:<id>`, or `cli` for external agents).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SubagentLane {
    pub key: String,
    /// What may run now: lowered after rate limits, raised again after successes.
    pub allowed: u32,
    /// The setting, or for CLI agents what fits in memory.
    pub max: u32,
    pub running: u32,
    /// Titles of the children waiting, first in line first.
    pub waiting: Vec<String>,
    /// Rate limits seen on this lane.
    pub throttled: u32,
}

/// Engines, limits and money: settings that apply to all sessions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EngineSettings {
    /// At a limit, go on on the next engine of `relay_order` without asking.
    pub relay_auto: bool,
    /// Engines to go on with, in order.
    pub relay_order: Vec<RunTarget>,
    /// A rough price next to the send button.
    pub show_estimate: bool,
    /// Review every finished task on the review engine (see `Roles`).
    pub auto_review: bool,
    /// Budget routing: simple steps of Henia's own sessions go to this model of the same
    /// provider. `None`: off.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cheap_model: Option<String>,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            relay_auto: false,
            relay_order: Vec::new(),
            show_estimate: false,
            auto_review: true,
            cheap_model: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EngineTarget {
    pub target: RunTarget,
    pub label: String,
    /// The engine waits for a limit until then, Unix time in milliseconds.
    #[ts(type = "number | null")]
    pub limited_until: Option<u64>,
    /// The engine the session runs on now.
    pub current: bool,
    /// Worked on the change of the evidence that was asked about.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub author: bool,
    /// Reviews that change unless the user picks another.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub reviewer: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum HandoffReason {
    /// The engine hit a limit and the user picked another one.
    Limit,
    /// Automatic mode picked the next engine of the order.
    Auto,
    /// The user moved the session without a limit.
    Manual,
    /// Back on the engine whose limit has reset.
    Return,
    /// The plan role took over while the session plans, or the code role after it.
    Role,
    /// A task's fallback chain: the run goes on on its next engine.
    Chain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Handoff {
    pub reason: HandoffReason,
    /// For a task's chain: what made the run go on on the next engine.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub cause: Option<SwitchCause>,
    /// `provider:<id>` or `agent:<id>`.
    pub from_engine: String,
    pub from_label: String,
    pub to_engine: String,
    pub to_label: String,
    /// What the new engine was given: the package as sent.
    pub package: String,
    #[ts(type = "number")]
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct RelayReturn {
    pub target: RunTarget,
    pub label: String,
    pub engine: String,
    /// When its limit resets. `None`: not known, no return is offered.
    #[ts(type = "number | null")]
    pub until: Option<u64>,
}

/// Which engine does what. `None` keeps the session's own engine.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Roles {
    #[serde(default)]
    #[ts(optional = nullable)]
    pub plan: Option<RunTarget>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub code: Option<RunTarget>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub review: Option<RunTarget>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum ReviewVerdict {
    Approve,
    Changes,
    /// The reviewer gave no clear verdict.
    Unclear,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct Review {
    pub verdict: ReviewVerdict,
    /// One line.
    pub summary: String,
    pub comments: Vec<String>,
    /// The review subagent.
    pub session_id: String,
    pub engine_label: String,
    #[ts(type = "number | null")]
    pub cost_usd: Option<f64>,
    /// The evidence whose change was reviewed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub evidence_id: Option<String>,
    /// When it ended, Unix time in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub at: Option<u64>,
    /// `comments` with the file and line taken out of the text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<_>", optional)]
    pub findings: Vec<ReviewFinding>,
    /// Why there is no result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<String>,
    /// Files changed while the reviewer read them.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub changed_during: bool,
    /// Whether the project changed since the review began. `None`: not looked at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub changed_since: Option<bool>,
    /// The reviewer still works. Never set in an event.
    #[serde(default, skip_serializing_if = "is_false")]
    #[ts(as = "Option<_>", optional)]
    pub running: bool,
}

/// One comment of a review.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ReviewFinding {
    /// Relative to the project, when the reviewer named a file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line: Option<u32>,
    pub text: String,
}

/// `args` of the review action `second_opinion`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SecondOpinion {
    pub evidence_id: String,
    /// `None`: the engine marked `reviewer` in `ListEngineTargets`. A choice is remembered
    /// for the engine that wrote the change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target: Option<RunTarget>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LimitsPanel {
    pub engines: Vec<EngineLimits>,
    /// Saved by the prompt cache this month.
    pub cache_saved_month_usd: f64,
    /// Saved by budget routing this month.
    pub routed_saved_month_usd: f64,
}

/// One limit window and how much of it is used, as the engine reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct LimitWindow {
    /// `5h`, `7d`, `requests`, `tokens`, `balance`.
    pub name: String,
    /// 0 to 100, when the engine reports a share.
    #[ts(optional = nullable)]
    pub used_percent: Option<f64>,
    /// What is left, in `unit`, when it reports amounts.
    #[ts(optional = nullable)]
    pub remaining: Option<f64>,
    #[ts(optional = nullable)]
    pub limit: Option<f64>,
    /// `requests`, `tokens`, `usd`, `diem`, `percent`.
    pub unit: String,
    #[ts(type = "number | null")]
    pub resets_at: Option<u64>,
    /// At this pace the window runs out then. Only with at least two readings.
    #[ts(type = "number | null")]
    pub runs_out_at: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EngineLimits {
    /// `provider:<id>` or `agent:<id>`.
    pub engine: String,
    pub label: String,
    pub windows: Vec<LimitWindow>,
    /// Where the limits were read: `response headers`, `~/.codex/sessions`, and so on.
    pub source: Option<String>,
    /// When they were read.
    #[ts(type = "number | null")]
    pub read_at: Option<u64>,
    /// Why there is nothing to show, when there is not.
    pub note: Option<String>,
    pub today: UsageTotals,
    pub week: UsageTotals,
    pub month: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CostEstimate {
    pub input_tokens: u32,
    /// Typical answer length in this session so far, or a default.
    pub output_tokens: u32,
    #[ts(optional = nullable)]
    pub usd: Option<f64>,
    /// The cache is likely to serve this many of the input tokens.
    pub cached_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CompareGroup {
    pub id: String,
    pub prompt: String,
    pub project_path: String,
    pub entries: Vec<CompareEntry>,
    /// The session kept with "Continue with this one".
    #[ts(optional = nullable)]
    pub picked: Option<String>,
    #[ts(type = "number")]
    pub created_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CompareEntry {
    pub session_id: String,
    pub label: String,
    pub state: SessionState,
    pub answer: String,
    #[ts(optional = nullable)]
    pub cost_usd: Option<f64>,
    /// From the send to the end of the answer.
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
    #[ts(optional = nullable)]
    pub error: Option<String>,
}

/// Where a secret can be used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SecretScope {
    Global,
    Project { path: String },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    /// The value itself.
    #[default]
    Text,
    /// A file whose content is the value, read when the agent uses it.
    File,
}

/// A secret as the user and the agent see it: never its value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SecretInfo {
    pub id: String,
    /// Letters, digits and `_`, as in an environment variable.
    pub name: String,
    pub description: String,
    pub scope: SecretScope,
    pub kind: SecretKind,
    /// For `File`: where the value is read from.
    #[ts(optional = nullable)]
    pub file_path: Option<String>,
    /// Command prefixes the secret may be used in. Empty with no domains: anywhere.
    pub allowed_commands: Vec<String>,
    /// Hosts the secret may be sent to, their subdomains included.
    pub allowed_domains: Vec<String>,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number | null")]
    pub last_used_at: Option<u64>,
    /// False when the value is missing (a file that is gone, a keyring entry removed).
    pub has_value: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SecretInput {
    /// `None` adds a secret.
    #[ts(optional = nullable)]
    pub id: Option<String>,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub scope: SecretScope,
    #[serde(default)]
    pub kind: SecretKind,
    /// The value for `Text`, the path for `File`. `None` keeps the stored one.
    #[ts(optional = nullable)]
    pub value: Option<String>,
    #[serde(default)]
    pub allowed_commands: Vec<String>,
    #[serde(default)]
    pub allowed_domains: Vec<String>,
}

/// The secrets a call uses, for a `Secret` permission request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SecretUse {
    pub names: Vec<String>,
    /// Some of them are used outside the commands or domains they are limited to: the
    /// question is asked every time, without "for this session".
    pub outside_scope: bool,
}

/// One thing `wait_for` waits for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WaitCondition {
    /// A TCP port accepts connections (`open`), or stops accepting them.
    Port {
        port: u16,
        #[serde(default = "localhost")]
        host: String,
        #[serde(default = "yes")]
        open: bool,
    },
    /// A line matching `pattern` appears in the output of a background process Henia
    /// started (`process_id`) or in a file (`path`). Only new lines count.
    Output {
        #[ts(optional = nullable)]
        process_id: Option<u32>,
        #[ts(optional = nullable)]
        path: Option<String>,
        pattern: String,
    },
    /// A file or folder changes, appears or disappears.
    File { path: String, change: FileWatch },
    /// A background process Henia started exits.
    ProcessExit { process_id: u32 },
    /// An HTTP address answers with `status` (any 2xx when not given).
    Http {
        url: String,
        #[ts(optional = nullable)]
        status: Option<u16>,
    },
    /// A GitHub Actions run finishes (`gh` is needed).
    GithubRun {
        run_id: String,
        #[ts(optional = nullable)]
        repo: Option<String>,
    },
    /// Every check of a pull request finishes (`gh` is needed).
    PrChecks {
        pr: String,
        #[ts(optional = nullable)]
        repo: Option<String>,
    },
    /// A line matching `pattern` comes from a serial port the session has open.
    Serial { port: String, pattern: String },
    /// An MQTT message on `topic` (a filter, any topic when not given) whose payload
    /// matches `pattern`, on the session's MQTT link.
    Mqtt {
        #[ts(optional = nullable)]
        topic: Option<String>,
        pattern: String,
    },
}

fn localhost() -> String {
    "127.0.0.1".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum FileWatch {
    Changed,
    Appears,
    Disappears,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum WaitState {
    Waiting,
    Met,
    TimedOut,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct WaitInfo {
    pub id: String,
    /// The `wait_for` call that started it.
    pub call_id: String,
    pub conditions: Vec<WaitCondition>,
    /// All conditions, not just one.
    pub all: bool,
    /// Started in the background: the turn went on, a message tells the agent the result.
    pub background: bool,
    pub state: WaitState,
    #[ts(type = "number")]
    pub started_at: u64,
    #[ts(type = "number")]
    pub timeout_ms: u64,
    #[ts(type = "number | null")]
    pub ended_at: Option<u64>,
    /// What happened, in a line: the condition that was met, the exit code, the error.
    #[ts(optional = nullable)]
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    Waiting,
    Merging,
    Verifying,
    Merged,
    Failed,
    /// Source files conflict: waits for the user's decision.
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MergeQueuedBy {
    User,
    Agent,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum MergeResolver {
    Agent,
    User,
}

/// One branch in the merge queue.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MergeItem {
    pub id: String,
    pub workspace_id: String,
    /// The session that worked in the copy.
    pub session_id: Option<String>,
    /// The session the copy belongs to: it gets the events and resolves with the agent.
    pub owner_session_id: String,
    pub label: String,
    pub branch: String,
    /// The repository's top folder.
    pub repo: String,
    pub target: String,
    pub state: MergeState,
    pub queued_by: MergeQueuedBy,
    #[ts(type = "number")]
    pub queued_at: u64,
    #[ts(type = "number | null")]
    pub finished_at: Option<u64>,
    /// Source files that conflict.
    pub conflicts: Vec<String>,
    /// Generated files that conflicted and were made again.
    pub regenerated: Vec<String>,
    /// Who resolves the conflicts, once the user chose.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub resolver: Option<MergeResolver>,
    /// The project's check after the merge.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub verify: Option<CheckResult>,
    /// Why it failed or waits.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
    /// The merge commit, once merged.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub commit: Option<String>,
    /// What each step did, for the log shown on demand.
    pub log: Vec<String>,
}

/// What Henia does when a limit or the session budget is near.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum NearLimitAction {
    /// Tells the agent and the user, nothing more.
    #[default]
    Notify,
    /// The agent is told to pause big work until the reset.
    Pause,
    /// Every step after the first one of a turn goes to the cheap model.
    Cheap,
    /// The session goes on on the next engine of its chain.
    NextEngine,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BudgetPolicy {
    /// The session's hard budget in US dollars: Henia asks before going over it.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub max_usd: Option<f64>,
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub max_tokens: Option<u64>,
    /// A limit or the budget counts as near from this share on, in percent.
    pub near_percent: u32,
    pub near_limit: NearLimitAction,
}

impl Default for BudgetPolicy {
    fn default() -> Self {
        Self {
            max_usd: None,
            max_tokens: None,
            near_percent: 80,
            near_limit: NearLimitAction::Notify,
        }
    }
}

/// One engine of the session: the current one or one of its fallback chain.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BudgetEngine {
    /// `provider:<id>` or `agent:<id>`.
    pub engine: String,
    pub label: String,
    pub current: bool,
    /// As the limits panel has them; empty when the engine reports none.
    pub windows: Vec<LimitWindow>,
    /// Spent this month on this engine, where prices or reports are known.
    pub month_usd: f64,
    /// Some of this month's requests have no known cost.
    pub month_unknown: bool,
    /// Known to be out until then: a window used up, an empty balance, or a limit hit.
    #[ts(type = "number | null")]
    pub out_until: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BudgetReport {
    pub session_id: String,
    pub engines: Vec<BudgetEngine>,
    /// The session and its children.
    pub spent_usd: f64,
    pub spent_unknown: bool,
    #[ts(type = "number")]
    pub tokens: u64,
    pub policy: BudgetPolicy,
    /// A limit of the current engine or the budget is near.
    pub near: bool,
    /// The hard budget is reached.
    pub over: bool,
    /// The line in the system message of Henia's own engine, when there is data for one.
    #[ts(optional = nullable)]
    pub line: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum BudgetNoticeKind {
    /// A window of the engine is nearly used.
    LimitNear,
    /// The session's budget is nearly spent.
    BudgetNear,
    /// The session's budget is spent.
    BudgetReached,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BudgetNotice {
    pub kind: BudgetNoticeKind,
    /// Tells a replayed event from a new one.
    pub id: String,
    #[ts(optional = nullable)]
    pub engine_label: Option<String>,
    /// The window's name, for `limit_near`.
    #[ts(optional = nullable)]
    pub window: Option<String>,
    /// Used, in percent.
    pub percent: f64,
    #[ts(type = "number | null")]
    pub resets_at: Option<u64>,
    /// The budget, for the budget kinds: dollars or tokens.
    #[ts(optional = nullable)]
    pub budget_usd: Option<f64>,
    #[ts(optional = nullable, type = "number | null")]
    pub budget_tokens: Option<u64>,
    /// What Henia does about it.
    pub action: NearLimitAction,
}

// ---- Hardware ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SerialPortKind {
    Usb,
    Bluetooth,
    Pci,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SerialPortInfo {
    pub name: String,
    pub kind: SerialPortKind,
    #[ts(optional = nullable)]
    pub vid: Option<u16>,
    #[ts(optional = nullable)]
    pub pid: Option<u16>,
    #[ts(optional = nullable)]
    pub serial_number: Option<String>,
    #[ts(optional = nullable)]
    pub manufacturer: Option<String>,
    #[ts(optional = nullable)]
    pub product: Option<String>,
    /// The board or adapter it probably is, from the USB ids.
    #[ts(optional = nullable)]
    pub board: Option<String>,
    /// Open now: at this speed.
    #[ts(optional = nullable)]
    pub baud: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SerialDir {
    /// From the device.
    Rx,
    /// To the device.
    Tx,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlotValue {
    pub key: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SerialLine {
    #[ts(type = "number")]
    pub at: u64,
    pub dir: SerialDir,
    pub text: String,
    /// The bytes, as hex pairs.
    pub hex: String,
    /// Numbers in the line, `key:value` or CSV, for the plotter.
    pub values: Vec<PlotValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum LineEnding {
    None,
    Lf,
    Cr,
    CrLf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct OpenSerial {
    pub port: String,
    pub baud: u32,
    /// The session that opened it; `None` for the user's serial monitor.
    #[ts(optional = nullable)]
    pub session_id: Option<String>,
    #[ts(optional = nullable)]
    pub board: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SimulatorKind {
    Wokwi,
    Qemu,
    Renode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum SimulatorState {
    Running,
    Exited,
    Stopped,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SimulatorRun {
    pub kind: SimulatorKind,
    pub process_id: u32,
    pub session_id: String,
    pub title: String,
    #[ts(type = "number")]
    pub started_at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MqttLink {
    pub broker: String,
    pub session_id: String,
    pub topics: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HardwareStatus {
    pub ports: Vec<OpenSerial>,
    pub simulators: Vec<SimulatorRun>,
    pub mqtt: Vec<MqttLink>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct CaptureShot {
    /// A PNG.
    pub path: String,
    pub width: u32,
    pub height: u32,
    #[ts(type = "number")]
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MqttMessage {
    #[ts(type = "number")]
    pub at: u64,
    pub topic: String,
    pub payload: String,
    pub retained: bool,
    /// Sent by the agent, not received.
    pub sent: bool,
    pub values: Vec<PlotValue>,
}

// ---------------------------------------------------------------------------------------
// Quality: visual regression, app logs, the done gate and the board

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum VisualMode {
    Baseline,
    Compare,
}

/// Where and how a screen is shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VisualTarget {
    /// The route or name the user knows it by: `/settings`, `home`.
    pub name: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub theme: AppTheme,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub locale: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum VisualState {
    /// Captured as the baseline, or no baseline to compare with yet.
    New,
    Same,
    Changed,
    Failed,
}

/// One changed area of a screen, with the elements under it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VisualRegion {
    pub rect: UiRect,
    /// Changed pixels in it.
    pub pixels: u32,
    /// Selectors of the smallest elements under it, at most a few.
    pub elements: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VisualScreen {
    /// Route, size, theme and locale in one name: `settings_1100x720_dark`.
    pub key: String,
    pub target: VisualTarget,
    pub state: VisualState,
    pub baseline_path: Option<String>,
    /// The shot of this run.
    pub current_path: Option<String>,
    /// The current shot dimmed with the changes outlined.
    pub diff_path: Option<String>,
    /// Changed pixels, in percent of the screen.
    pub changed_percent: f64,
    pub regions: Vec<VisualRegion>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AppLogKind {
    /// `console.error`, `console.warn` and the browser's own messages.
    Console,
    /// An uncaught exception or unhandled rejection.
    Exception,
    /// A request that failed (status 400 or more, CORS, no answer) or was slow.
    Network,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum AppLogLevel {
    Error,
    Warning,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AppLogHeader {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AppLogEntry {
    #[ts(type = "number")]
    pub id: u64,
    /// Unix ms.
    #[ts(type = "number")]
    pub at: u64,
    pub kind: AppLogKind,
    pub level: AppLogLevel,
    pub text: String,
    /// `file:line:column` of the message or the exception.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub source: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub stack: Option<String>,
    /// A request's address, with secrets in its query taken out.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub url: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub method: Option<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub status: Option<u16>,
    #[serde(default)]
    #[ts(optional = nullable, type = "number | null")]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub slow: bool,
    /// Response headers of a failed or slow request, without cookies or authorization.
    #[serde(default)]
    pub headers: Vec<AppLogHeader>,
    /// The same message in a row, counted once.
    #[serde(default = "one")]
    pub count: u32,
}

fn one() -> u32 {
    1
}

/// The project's quality settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QualitySettings {
    /// Checks before a turn that changed files ends.
    pub gate: bool,
    /// How many times a red check sends the agent back before the turn ends anyway.
    pub max_attempts: u32,
    /// The project's verify commands.
    pub commands: bool,
    /// `ui_check` on the open app, when UI files changed.
    pub ui: bool,
    /// `visual_compare`, when a baseline exists.
    pub visual: bool,
    /// For one command.
    pub timeout_secs: u32,
    /// Visual baselines in `.henia/baselines` of the repository, not in Henia's data.
    pub baselines_in_repo: bool,
}

impl Default for QualitySettings {
    fn default() -> Self {
        Self {
            gate: true,
            max_attempts: 2,
            commands: true,
            ui: true,
            visual: true,
            timeout_secs: 600,
            baselines_in_repo: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum VerifySource {
    /// `.henia/verify.json`.
    File,
    /// The project card's commands.
    Card,
    /// Found from the project's files: cargo, npm, pnpm, yarn, pytest, go.
    Detected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct VerifyCommand {
    pub name: String,
    pub command: String,
    /// Relative to the project; empty for the project folder.
    pub cwd: String,
    pub source: VerifySource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct QualityView {
    pub settings: QualitySettings,
    /// What the gate runs for a change anywhere in the project.
    pub commands: Vec<VerifyCommand>,
    pub file_path: String,
    pub file_hash: Option<String>,
    pub file_error: Option<String>,
    /// The file's commands run only while this is true.
    pub trusted: bool,
    /// Screens with a baseline.
    pub baselines: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum GateCheckKind {
    Command,
    UiCheck,
    Visual,
    /// Files another session claimed on the board.
    Board,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GateCheck {
    pub kind: GateCheckKind,
    /// The command, or the screens looked at.
    pub name: String,
    pub ok: bool,
    /// What happened, as a code the client words: `exit:N`, `timeout:SECS`, `stopped`,
    /// `not_allowed`, `errors:N`, `changed:N`, `failed`; for the board the files. Empty
    /// when green.
    pub summary: String,
    /// The end of a command's output.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub output: Option<String>,
    #[ts(type = "number")]
    pub duration_ms: u64,
    /// `ui_check` or `visual_compare`, for the same card as the tools.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub result: Option<ToolResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct GateRun {
    /// Tells a replayed event from a new one.
    pub id: String,
    /// 1 for the first run of the turn.
    pub attempt: u32,
    pub max_attempts: u32,
    pub checks: Vec<GateCheck>,
    pub passed: bool,
    /// Red at the last attempt: the turn ended anyway.
    pub gave_up: bool,
    /// The files the turn changed, at most a few dozen.
    pub changed: Vec<String>,
}

/// What is known about the result of a turn, from the least to the most.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceOutcome {
    /// Nothing Henia saw checks the change.
    Unverified,
    /// Every check that ran did so before the last change.
    Stale,
    /// Something passed, and something that should have been checked was not.
    Partial,
    Passed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceFileStatus {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EvidenceFile {
    /// Relative to the project.
    pub path: String,
    pub status: EvidenceFileStatus,
    /// Lines this turn added and removed. `None`: not known (a binary or large file, or
    /// one whose earlier text Henia did not see).
    #[ts(optional = nullable)]
    pub added: Option<u32>,
    #[ts(optional = nullable)]
    pub removed: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Test,
    Types,
    Lint,
    Build,
    /// A command of the project's own whose purpose Henia cannot tell.
    Command,
    /// `ui_check`.
    Layout,
    /// `visual_compare`.
    Visual,
}

/// Who saw the check run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    /// Henia ran it before the turn ended.
    Gate,
    /// The agent ran it through Henia.
    Tool,
    /// The external agent ran it itself; the exit code is from its tool log.
    AgentLog,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceResult {
    Passed,
    Failed,
    /// Screens differ from the baseline: neither good nor bad until somebody looks.
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EvidenceCheck {
    pub kind: EvidenceKind,
    /// The command; empty for the layout and the visual check.
    pub name: String,
    /// Relative to the project; empty for the project folder.
    pub cwd: String,
    pub source: EvidenceSource,
    pub result: EvidenceResult,
    #[ts(optional = nullable)]
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Layout errors, or screens that changed.
    #[ts(optional = nullable)]
    pub count: Option<u32>,
    /// When it ended, Unix time in milliseconds.
    #[ts(type = "number")]
    pub at: u64,
    #[ts(type = "number")]
    pub duration_ms: u64,
    /// Files changed after it, still in this turn.
    pub stale: bool,
    /// How many times it ran in the turn; this is the last run.
    pub runs: u32,
}

/// Why something is not verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceGapKind {
    /// A check of the project that covers the change did not run: its command.
    NotRun,
    /// The user did not allow the command.
    NotAllowed,
    /// The command ran, its exit code did not reach Henia.
    NoExitCode,
    /// The command ran, its exit code is that of another program (a pipe, `|| true`).
    ExitHidden,
    /// Started in the background: Henia did not see how it ended.
    Background,
    /// Nothing in the project says how to check this change.
    NoChecks,
    /// Something passed, but no tests ran.
    NoTests,
    /// UI files changed and nobody looked at the screen.
    NotSeen,
    /// The layout check did not work.
    LayoutFailed,
    /// Outside git Henia sees only the files changed with its tools.
    NoGit,
    /// Henia restarted during the turn: what came before is not recorded.
    Restarted,
    /// The turn did not reach its end.
    Unfinished,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EvidenceGap {
    pub kind: EvidenceGapKind,
    /// The command, when it is about one.
    #[ts(optional = nullable)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EvidenceShot {
    /// The PNG in Henia's data folder. Never part of what is copied out.
    pub path: String,
    pub width: u32,
    pub height: u32,
    #[ts(optional = nullable)]
    pub theme: Option<AppTheme>,
    /// Files changed after it.
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct EvidenceEngine {
    /// The external agent, or the provider.
    pub name: String,
    #[ts(optional = nullable)]
    pub model: Option<String>,
    /// `agent:<id>` or `henia:<provider>:<model>`. Older records have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub key: Option<String>,
}

/// What backs "done" for a turn that changed files: only what Henia or the tool log saw.
/// What the agent says about it is no part of it. No absolute path of the project in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TaskEvidence {
    pub id: String,
    pub session_id: String,
    /// The user message the turn answered.
    #[ts(optional = nullable)]
    pub message_id: Option<String>,
    /// The start of that message.
    pub request: String,
    /// When the turn ended, Unix time in milliseconds.
    #[ts(type = "number")]
    pub at: u64,
    pub ended: TurnEnd,
    pub outcome: EvidenceOutcome,
    /// At most a few hundred; `files_total` counts all.
    pub files: Vec<EvidenceFile>,
    pub files_total: u32,
    pub checks: Vec<EvidenceCheck>,
    pub gaps: Vec<EvidenceGap>,
    pub shots: Vec<EvidenceShot>,
    /// The engines that worked in the turn, in order.
    pub engines: Vec<EvidenceEngine>,
    /// USD, when known.
    #[ts(optional = nullable)]
    pub cost: Option<f64>,
    #[ts(optional = nullable)]
    pub branch: Option<String>,
    /// The commit the project was at when the turn ended.
    #[ts(optional = nullable)]
    pub commit: Option<String>,
    /// The files were not all committed: the state is the commit and the changes on it.
    pub uncommitted: bool,
    /// A short hash of the files as they were.
    pub state: String,
    /// Whether the project changed since the turn ended. `None`: not looked at.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub changed_since: Option<bool>,
    /// What other engines said about the change, latest first. An opinion, no check: the
    /// outcome does not depend on it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<_>", optional)]
    pub reviews: Vec<Review>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BoardClaim {
    pub id: String,
    pub session_id: String,
    pub session_title: String,
    /// Files, folders or globs relative to the project.
    pub paths: Vec<String>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub note: Option<String>,
    #[ts(type = "number")]
    pub at: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum BoardPostKind {
    /// What a session did.
    Done,
    /// A note for the others.
    Note,
    /// What the next one should take over.
    Handover,
    /// Henia's own line: a claim taken, released or expired.
    System,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BoardPost {
    pub id: String,
    pub session_id: String,
    pub session_title: String,
    pub kind: BoardPostKind,
    pub text: String,
    #[serde(default)]
    pub paths: Vec<String>,
    #[ts(type = "number")]
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct BoardView {
    /// The project (the original, for a copy).
    pub project: String,
    pub claims: Vec<BoardClaim>,
    /// Newest last.
    pub posts: Vec<BoardPost>,
}

/// Bounded UI history projection; never used as model context.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ContentRef {
    pub id: String,
    pub kind: ContentKind,
    #[ts(type = "number")]
    pub bytes: u64,
    pub sha256: String,
    pub message_id: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum ContentKind {
    Event,
    Message,
    Snapshot,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HistoryEntry {
    pub index: String,
    #[ts(type = "number")]
    pub at: u64,
    pub event: Option<Event>,
    pub deferred: Option<ContentRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionPage {
    pub message_order: Vec<String>,
    pub checkpoints: Vec<HistorySeed>,
    pub session: SessionSnapshot,
    pub entries: Vec<HistoryEntry>,
    pub cursor: Option<String>,
    pub revision: String,
    pub deferred_messages: Vec<ContentRef>,
    pub snapshot_ref: Option<ContentRef>,
}
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionContent {
    pub data_base64: String,
    #[ts(type = "number | null")]
    pub next_offset: Option<u64>,
    #[ts(type = "number")]
    pub total_bytes: u64,
    pub sha256: String,
}

/// Before replay, hydrate this message's text/tool lifecycle from its complete Message.
/// A null boundary denotes a stored message with no event in this page.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct HistorySeed {
    pub message_id: String,
    pub before_index: Option<String>,
}

// ---- Pull requests ----

/// Why there is nothing to show or to open, for the interface to say what to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestBlock {
    NoGit,
    /// No commit yet.
    NoCommit,
    /// No remote on GitHub.
    NoRemote,
    /// `gh` is not installed.
    NoGh,
    SignedOut,
    /// The account of `gh` does not see the repository.
    NoAccess,
    Offline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Draft,
    Open,
    Merged,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestReview {
    Approved,
    ChangesRequested,
    /// The repository wants a review that is not there yet.
    Required,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestCheck {
    pub name: String,
    /// Only an https address.
    #[ts(optional = nullable)]
    pub url: Option<String>,
    /// The log can be read: a job of GitHub Actions.
    pub log: bool,
}

/// What a reviewer asks for and nobody has resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestRemark {
    pub author: String,
    #[ts(optional = nullable)]
    pub path: Option<String>,
    #[ts(optional = nullable)]
    pub line: Option<u32>,
    pub text: String,
    #[ts(optional = nullable)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequest {
    pub number: u32,
    pub url: String,
    pub title: String,
    /// `owner/name` it asks to merge into.
    pub repo: String,
    pub base: String,
    pub branch: String,
    pub state: PullRequestState,
    pub conflicts: bool,
    pub passed: u32,
    pub pending: u32,
    /// Skipped, neutral or cancelled.
    pub skipped: u32,
    /// More checks than were read.
    pub unread: u32,
    pub failed: Vec<PullRequestCheck>,
    #[ts(optional = nullable)]
    pub review: Option<PullRequestReview>,
    pub remarks: Vec<PullRequestRemark>,
    /// Open remarks of people without a role in the repository. They stay on GitHub and are
    /// not given to the agent.
    pub outside: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestView {
    #[ts(optional = nullable)]
    pub pull: Option<PullRequest>,
    #[ts(optional = nullable)]
    pub block: Option<PullRequestBlock>,
    /// The last look failed; `pull` is then what was known before.
    #[ts(optional = nullable)]
    pub error: Option<String>,
    #[ts(optional = nullable, type = "number | null")]
    pub checked_at: Option<u64>,
    /// Commits of the branch that are not on GitHub.
    pub ahead: u32,
    /// Files changed and not committed.
    pub changed: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestChange {
    /// Relative to the repository.
    pub path: String,
    pub status: EvidenceFileStatus,
    /// Its content as it was shown, to notice a later change.
    pub stamp: String,
    /// Changed by this session, and not a file that usually holds secrets.
    pub picked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestDraft {
    #[ts(optional = nullable)]
    pub block: Option<PullRequestBlock>,
    /// `owner/name` the pull request goes to.
    pub repo: String,
    /// `owner/name` the branch goes to: another one for a fork.
    pub from: String,
    /// Everyone can read the repository.
    pub public: bool,
    pub base: String,
    pub branch: String,
    /// The branch does not exist yet: the project is on the main branch, or on none.
    pub new_branch: bool,
    /// The commit the project is at.
    pub head: String,
    pub changes: Vec<PullRequestChange>,
    /// Changed files past the ones listed.
    pub more_changes: u32,
    /// Subjects of the commits it would have, newest first.
    pub commits: Vec<String>,
    /// Files those commits change.
    pub files: Vec<String>,
    pub title: String,
    /// The project's template for descriptions.
    #[ts(optional = nullable)]
    pub template: Option<String>,
    /// The open pull request the branch has already: a push updates it.
    #[ts(optional = nullable)]
    pub number: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestPick {
    pub path: String,
    pub stamp: String,
}

/// The texts others will read.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestTexts {
    pub title: String,
    pub body: String,
    /// The message of the commit.
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PullRequestSend {
    /// `repo`, `from`, `base` and `head` of the draft: when one is another by now, nothing
    /// is sent.
    pub repo: String,
    pub from: String,
    pub base: String,
    pub head: String,
    pub branch: String,
    /// Files to commit first; empty commits nothing.
    pub files: Vec<PullRequestPick>,
    pub texts: PullRequestTexts,
    /// Create the pull request after the push; `false` only pushes to the one that is there.
    pub open: bool,
    pub draft: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestFix {
    Ci,
    Remarks,
}
