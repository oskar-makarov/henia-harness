// The wire protocol comes from the core: crates/henia-protocol generates these
// TypeScript files (cargo test -p henia-protocol). The UI imports them as they are,
// so there is one source of truth. Only UI helpers live below.
import type { Command } from '@protocol/Command';
import type { ResponseData } from '@protocol/ResponseData';
import type { Event } from '@protocol/Event';

export type { Command, ResponseData, Event };
export type { ClientMessage } from '@protocol/ClientMessage';
export type { ServerMessage } from '@protocol/ServerMessage';
export type { SessionInfo } from '@protocol/SessionInfo';
export type { SessionSnapshot } from '@protocol/SessionSnapshot';
export type { SessionState } from '@protocol/SessionState';
export type { TimedEvent } from '@protocol/TimedEvent';
export type { Message } from '@protocol/Message';
export type { ModelInfo } from '@protocol/ModelInfo';
export type { PermissionDecision } from '@protocol/PermissionDecision';
export type { PermissionKind } from '@protocol/PermissionKind';
export type { PermissionMode } from '@protocol/PermissionMode';
export type { PermissionRequest } from '@protocol/PermissionRequest';
export type { PlanItem } from '@protocol/PlanItem';
export type { PlanStatus } from '@protocol/PlanStatus';
export type { ProviderInfo } from '@protocol/ProviderInfo';
export type { ProviderInput } from '@protocol/ProviderInput';
export type { ProviderKind } from '@protocol/ProviderKind';
export type { PromptBlock } from '@protocol/PromptBlock';
export type { RawRequest } from '@protocol/RawRequest';
export type { SystemPromptView } from '@protocol/SystemPromptView';
export type { ToolResult } from '@protocol/ToolResult';
export type { LimitWait } from '@protocol/LimitWait';
export type { LimitSettings } from '@protocol/LimitSettings';
export type { Schedule } from '@protocol/Schedule';
export type { DeletePreview } from '@protocol/DeletePreview';
export type { NewSchedule } from '@protocol/NewSchedule';
export type { ScheduleKind } from '@protocol/ScheduleKind';
export type { TaskMode } from '@protocol/TaskMode';
export type { EventSource } from '@protocol/EventSource';
export type { ScheduleHook } from '@protocol/ScheduleHook';
export type { TaskRun } from '@protocol/TaskRun';
export type { TaskOutcome } from '@protocol/TaskOutcome';
export type { TaskSwitch } from '@protocol/TaskSwitch';
export type { SwitchCause } from '@protocol/SwitchCause';
export type { TaskNotice } from '@protocol/TaskNotice';
export type { UsageReport } from '@protocol/UsageReport';
export type { UsageTotals } from '@protocol/UsageTotals';
export type { TurnEnd } from '@protocol/TurnEnd';
export type { Usage } from '@protocol/Usage';
export type { RemoteDevice } from '@protocol/RemoteDevice';
export type { RemoteSettings } from '@protocol/RemoteSettings';
export type { RemoteStatus } from '@protocol/RemoteStatus';
export type { RemotePairing } from '@protocol/RemotePairing';
export type { Compaction } from '@protocol/Compaction';
export type { CompactionSettings } from '@protocol/CompactionSettings';
export type { WebSettings } from '@protocol/WebSettings';
export type { WebStatus } from '@protocol/WebStatus';
export type { WebSearchProvider } from '@protocol/WebSearchProvider';
export type { ToolCallMode } from '@protocol/ToolCallMode';
export type { ToolCallModeRule } from '@protocol/ToolCallModeRule';
export type { Fork } from '@protocol/Fork';
export type { ForkTails } from '@protocol/ForkTails';
export type { RewindFile } from '@protocol/RewindFile';
export type { RewindMode } from '@protocol/RewindMode';
export type { RewindPreview } from '@protocol/RewindPreview';
export type { SearchHit } from '@protocol/SearchHit';
export type { SearchQuery } from '@protocol/SearchQuery';
export type { ProcessInfo } from '@protocol/ProcessInfo';
export type { ProcessKind } from '@protocol/ProcessKind';
export type { OrphanProcess } from '@protocol/OrphanProcess';
export type { ProjectGroup } from '@protocol/ProjectGroup';

/** Which answer each command gets. Checked at run time, see `Transport.request`. */
export const ANSWER = {
  ListSessions: 'Sessions',
  CreateSession: 'Session',
  OpenExternalSession: 'Session',
  GetSession: 'Session',
  GetSessionPage: 'SessionPage',
  GetSessionContent: 'SessionContent',
  SendMessage: 'MessageAccepted',
  SendNow: 'Ok',
  CaptureReview: 'ReviewCapture',
  ReviewAction: 'ReviewCapture',
  AddReviewComment: 'ReviewDraft',
  RemoveReviewComment: 'ReviewDraft',
  ResolveReviewComment: 'ReviewDraft',
  SubmitReview: 'MessageAccepted',
  PromoteSubagent: 'Ok',
  GetSandbox: 'Sandbox',
  SetSandbox: 'Ok',
  GetDelegationSettings: 'DelegationSettings',
  SetDelegationSettings: 'Ok',
  ListAgentTypes: 'AgentTypes',
  SaveAgentType: 'Ok',
  GetUsage: 'Usage',
  GetLimits: 'Limits',
  GetUsageSummary: 'UsageSummary',
  ContinueNow: 'Ok',
  CancelWait: 'Ok',
  GetLimitSettings: 'LimitSettings',
  SetLimitSettings: 'Ok',
  GetAutoSettings: 'AutoSettings',
  SetAutoSettings: 'Ok',
  GetGenerationSettings: 'GenerationSettings',
  SetGenerationSettings: 'Ok',
  GetNetworkSettings: 'Network',
  SetNetworkSettings: 'Network',
  StartPairing: 'Pairing',
  ListDevices: 'Devices',
  RevokeDevice: 'Ok',
  GetRemote: 'Remote',
  SetRemote: 'Remote',
  StartRemotePairing: 'RemotePairing',
  RevokeRemoteDevice: 'Remote',
  SetRemoteRecoveryKey: 'Ok',
  ForkRemoteDevice: 'RemoteDeviceForked',
  ForgetRemote: 'Remote',
  SetBrowserViewport: 'Browser',
  CaptureBrowserReview: 'ReviewCapture',
  GetBrowser: 'Browser',
  StartBrowser: 'Browser',
  StopBrowser: 'Browser',
  DownloadBrowser: 'Browser',
  SetBrowserControl: 'Browser',
  BrowserInput: 'Browser',
  ListBrowserSites: 'BrowserSites',
  ForgetBrowserSite: 'Ok',
  GetAppInfo: 'AppInfo',
  ListPermissionRules: 'PermissionRules',
  DeletePermissionRule: 'Ok',
  GetComputerUse: 'ComputerUse',
  SetComputerUse: 'ComputerUse',
  SetSessionAutoContinue: 'Ok',
  CreateSchedule: 'Schedule',
  ListSchedules: 'Schedules',
  CancelSchedule: 'Ok',
  UpdateSchedule: 'Schedule',
  SetSchedulePaused: 'Schedule',
  RunScheduleNow: 'Ok',
  GetScheduleHook: 'ScheduleHook',
  RenameSession: 'Ok',
  PreviewDeleteSession: 'DeletePreview',
  DeleteSession: 'SessionDeleted',
  UndoDeleteSession: 'Ok',
  ArchiveSession: 'Ok',
  UnarchiveSession: 'Ok',
  ListMcpServers: 'McpServers',
  SaveMcpServer: 'McpServer',
  DeleteMcpServer: 'Ok',
  ReconnectMcpServer: 'McpServer',
  ListMcpTools: 'McpTools',
  ListMcpResources: 'McpResources',
  ReadMcpResource: 'McpText',
  ListMcpPrompts: 'McpPrompts',
  GetMcpPrompt: 'McpText',
  McpLogin: 'McpLoginStarted',
  McpLogout: 'Ok',
  McpServerIcon: 'McpIcon',
  CancelQueued: 'Ok',
  Stop: 'Ok',
  ResolvePermission: 'Ok',
  AnswerQuestion: 'Ok',
  GetPushKey: 'PushKey',
  SetPushSubscription: 'Ok',
  SetPermissionMode: 'Ok',
  ListProviders: 'Providers',
  SaveProvider: 'Provider',
  TestProvider: 'ProviderTest',
  ListProviderPresets: 'ProviderPresets',
  ListModels: 'Models',
  GetModelCatalog: 'ModelCatalog',
  RefreshModels: 'ModelCatalog',
  SetModelsEnabled: 'ModelCatalog',
  ListSessionModels: 'Models',
  SetModel: 'Ok',
  SetAgentOption: 'Ok',
  DetectAgents: 'Agents',
  SaveCustomAgent: 'Ok',
  GetAgentRegistry: 'AgentRegistry',
  InstallAgent: 'AgentInstalled',
  ImportInventory: 'Inventory',
  ApplyImport: 'ImportReport',
  ListSkills: 'Skills',
  SetSkillEnabled: 'Ok',
  GetSystemPrompt: 'SystemPrompt',
  SetBasePrompt: 'Ok',
  GetLastRequest: 'LastRequest',
  GetTelemetry: 'Telemetry',
  SetTelemetryConsent: 'Telemetry',
  ResetTelemetryId: 'Telemetry',
  GetTelemetrySchema: 'TelemetrySchema',
  GetTelemetrySent: 'TelemetrySent',
  RecordTelemetryEvent: 'Ok',
  SetTelemetryContext: 'Ok',
  SetTelemetryPast: 'Telemetry',
  GetTelemetryPast: 'TelemetryPast',
  PrepareSupportDiagnostics: 'SupportDiagnostics',
  GetSpaceRuntimeUpdate: 'SpaceRuntimeUpdate',
  CheckSpaceRuntimeUpdate: 'SpaceRuntimeUpdate',
  SendSupport: 'Support',
  GetMemory: 'Memory',
  EnableMemory: 'Memory',
  DisableMemory: 'Memory',
  ReconnectMemory: 'Memory',
  SetMemoryPrompt: 'Ok',
  SetMemoryInPrompt: 'Ok',
  GetCompactionSettings: 'CompactionSettings',
  SetCompactionSettings: 'Ok',
  CompactSession: 'Ok',
  GetWebSettings: 'WebSettings',
  SetWebSettings: 'WebSettings',
  GetToolCallModes: 'ToolCallModes',
  SetToolCallMode: 'ToolCallModes',
  ListWorkspaces: 'Workspaces',
  GetWorkspaceDiff: 'WorkspaceDiff',
  ApplyWorkspace: 'Applied',
  DeleteWorkspace: 'Ok',
  ListOrphanWorkspaces: 'Workspaces',
  CleanOrphanWorkspaces: 'Cleaned',
  GetWorkspaceSizes: 'WorkspaceSizes',
  CleanWorkspaceBuild: 'BuildCleaned',
  StartAttempts: 'AttemptGroup',
  ListAttempts: 'AttemptGroups',
  ApplyAttempt: 'Applied',
  ReviseAttempt: 'Ok',
  DiscardAttempts: 'Ok',
  CreateIsolatedSubsession: 'Session',
  ListProcesses: 'Processes',
  StopProcess: 'Processes',
  CleanSessionFootprint: 'Processes',
  ListOrphanProcesses: 'OrphanProcesses',
  StopOrphanProcesses: 'OrphanProcesses',
  SearchSessions: 'SearchResults',
  EditMessage: 'Ok',
  RetryMessage: 'Ok',
  SwitchBranch: 'Session',
  GetBranches: 'Branches',
  GetRewindPreview: 'RewindPreview',
  Rewind: 'Rewound',
  ListRules: 'Rules',
  SetRuleEnabled: 'Ok',
  GetProjectCard: 'ProjectCard',
  SaveProjectCard: 'Ok',
  AddCardDecision: 'ProjectCard',
  PreviewCardSpread: 'CardSpread',
  ApplyCardSpread: 'CardSpread',
  GetKnowledge: 'Knowledge',
  SetKnowledge: 'Knowledge',
  GetPromises: 'Promises',
  DeletePromise: 'Promises',
  SetSessionScope: 'Ok',
  GetHooks: 'Hooks',
  SaveHooks: 'Hooks',
  TrustProjectHooks: 'Hooks',
  GetStyles: 'Styles',
  SetStyles: 'Styles',
  SetSessionStyle: 'Ok',
  GetSubagentQueue: 'SubagentQueue',
  GetEngineSettings: 'EngineSettings',
  SetEngineSettings: 'EngineSettings',
  ListEngineTargets: 'EngineTargets',
  ContinueOn: 'Ok',
  ReturnToEngine: 'Ok',
  GetRoles: 'Roles',
  SetRoles: 'Roles',
  GetLimitsPanel: 'LimitsPanel',
  EstimateCost: 'CostEstimate',
  StartCompare: 'CompareGroup',
  ListCompares: 'CompareGroups',
  PickCompare: 'CompareGroup',
  StartResearch: 'Session',
  ListProjectGroups: 'ProjectGroups',
  CreateProjectGroup: 'ProjectGroups',
  RenameProjectGroup: 'ProjectGroups',
  ReorderProjectGroups: 'ProjectGroups',
  SetProjectGroupCollapsed: 'ProjectGroups',
  DeleteProjectGroup: 'ProjectGroups',
  MoveSessionToGroup: 'ProjectGroups',
  StartAgentSignIn: 'AgentSignIn',
  SendAgentSignInCode: 'Ok',
  CancelAgentSignIn: 'Ok',
  SetSessionRoots: 'Ok',
  SaveAttachment: 'Attachment',
  ReadImage: 'ImageData',
  ReadMedia: 'MediaData',
  ListSecrets: 'Secrets',
  SaveSecret: 'Secrets',
  DeleteSecret: 'Secrets',
  CancelToolWait: 'Ok',
  ListMergeQueue: 'MergeQueue',
  QueueMerge: 'MergeItem',
  RetryMerge: 'MergeItem',
  RemoveMerge: 'Ok',
  ResolveMerge: 'MergeFiles',
  SetAutoMerge: 'Ok',
  GetBudget: 'Budget',
  GetBudgetPolicy: 'BudgetPolicy',
  SetBudgetPolicy: 'BudgetPolicy',
  GetHardware: 'Hardware',
  ListSerialPorts: 'SerialPorts',
  OpenSerial: 'Hardware',
  CloseSerial: 'Hardware',
  WriteSerial: 'Ok',
  SerialHistory: 'SerialLines',
  StopAllHardware: 'Hardware',
  GetQuality: 'Quality',
  SaveQuality: 'Quality',
  TrustVerifyFile: 'Quality',
  AcceptVisual: 'VisualAccepted',
  GetAppLogs: 'AppLogs',
  GetBoard: 'Board',
  ReleaseBoardClaim: 'Board',
  GetPullRequest: 'PullRequest',
  PreparePullRequest: 'PullRequestDraft',
  SendPullRequest: 'PullRequestSent',
  FixPullRequest: 'MessageAccepted',
  GetLook: 'Look',
  SetLook: 'Ok',
  ListSpaces: 'Spaces',
  ListSshHosts: 'SshHosts',
  CheckSshHost: 'SshCheck',
  SshServer: 'SshServer',
  SpaceFiles: 'SpaceFiles',
  SpaceEdit: 'SpaceFiles',
  ConnectSpaceRuntime: 'Space',
  OpenSpaceRuntime: 'Ok',
  CloseSpaceRuntime: 'Ok',
  SpaceCoreSend: 'Ok',
  SaveSpace: 'Space',
  DeleteSpace: 'Ok',
  OpenSpace: 'Space',
  CloseSpace: 'Ok',
  RefreshSpace: 'Space',
  RefreshSpaceProjects: 'Space',
  SpaceInput: 'Ok',
  SetSpaceViewport: 'Ok',
  ListSpaceSessions: 'SpaceSessions',
  OpenSpaceTerminal: 'Ok',
  WriteSpaceTerminal: 'Ok',
  ResizeSpaceTerminal: 'Ok',
  GetSpaceSessionEvents: 'SpaceSessionEvents',
} as const satisfies Record<Command['type'], ResponseData['type']>;

export type Answer<C extends Command> = Extract<ResponseData, { type: (typeof ANSWER)[C['type']] }>;

export type ConnectionState = 'connecting' | 'open' | 'closed';

export interface Transport {
  /** Sends a command. Rejects with the core's message when the command fails. */
  request<C extends Command>(command: C, options?: { signal?: AbortSignal; timeoutMs?: number }): Promise<Answer<C>>;
  /** Events of all sessions. */
  subscribe(listener: (sessionId: string, event: Event) => void): () => void;
  /** Connection changes. `open` after a reconnect means local state may be stale. */
  onState(listener: (state: ConnectionState) => void): () => void;
}

/** Checks that the answer has the variant the command expects. */
export function expectAnswer<C extends Command>(command: C, data: ResponseData | null): Answer<C> {
  const want = ANSWER[command.type];
  if (!data || data.type !== want) throw new Error(`Unexpected answer to ${command.type}: ${data?.type ?? 'nothing'}`);
  return data as Answer<C>;
}
