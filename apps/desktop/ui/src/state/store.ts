import { create } from 'zustand';
import type { ConnectionState, DeletePreview, Event, LimitSettings, ModelInfo, NewSchedule, PermissionMode, ProviderInfo, Schedule, ScheduleKind, SessionInfo, TaskMode } from '../protocol/types';
import { remoteClient, transport } from '../transport';
import { spaceClient, tellSpaceHost, useSpaceHistory } from '../lib/spaceClient';
import { applyTheme } from '../lib/theme';
import { effectiveScope, lookOf, saveTheme } from '../lib/appearance';
import { confirmPresence } from '../remote/presence';
import { setLocale, t, type LocaleSetting } from '../i18n';
import type { LocalEvent } from './view';
import type { ModelCatalog } from '@protocol/ModelCatalog';
import { fromPage, fromSnapshot, reduce, type HistoryPage, type HistoryRef, type Decision, type SessionState } from './reducer';
import { describeAgentCall } from '../protocol/tools';
import { readSetup } from './setup';
import { feature } from '../lib/privacy';
import { failStart, finish, reach } from '../lib/startup';
import { loadWorkspace, saveWorkspace } from '../lib/workspace';
import { useTerminals } from '../lib/terminals';
import { followFeed, revealWaiting } from '../lib/feedScroll';
import { sessionProject, withoutCopyProjects } from '../lib/sessionProject';
import { usableAgents } from '../lib/agentPrefs';
import { answeredRequests } from '../lib/attention';

const restored = loadWorkspace();
const PANEL_TABS: PanelTab[] = ['plan', 'changes', 'terminal', 'agents', 'board', 'schedules', 'browser', 'preview', 'files', 'serial'];

export type View = 'session' | 'welcome' | 'general' | 'appearance' | 'updates' | 'about' | 'engines' | 'providers' | 'defaults' | 'permissions' | 'isolation' | 'prompt' | 'connectors' | 'skills' | 'import' | 'usage' | 'remote' | 'privacy' | 'memory' | 'support' | 'web' | 'processes' | 'card' | 'rules' | 'knowledge' | 'hooks' | 'quality' | 'promises' | 'styles' | 'relay' | 'tasks' | 'secrets' | 'data';
export type PanelTab = 'plan' | 'changes' | 'terminal' | 'agents' | 'board' | 'schedules' | 'browser' | 'preview' | 'files' | 'serial';

export type Theme = 'dark' | 'light';

/** What the task editor opens with: a task to change, or the start of a new one. */
export interface TaskEditorState {
  schedule?: Schedule;
  prompt?: string;
  name?: string;
  kind?: ScheduleKind;
  mode?: TaskMode;
  /** Made from the composer: a sentence about failing engines becomes the chain. */
  fromChat?: boolean;
}

const THEME_KEY = 'henia.theme';
const PROJECTS_KEY = 'henia.projects';
const HIDDEN_PROJECTS_KEY = 'henia.hiddenProjects';
const MANAGED_PROJECTS_KEY = 'henia.projects.userManaged';
const DEFAULT_KEY = 'henia.defaultModel';
const MODE_KEY = 'henia.defaultMode';
/** Whether the session list on the left is folded away; a layout choice, kept apart from the restored workspace. */
const SIDEBAR_KEY = 'henia.sidebarOff';
const SIDEBAR_WIDTH_KEY = 'henia.sidebarWidth';
/** How long a delivered message stays on the composer as delivered. */
const DELIVERED_MS = 1800;
const NARROW = '(max-width: 1279px)';
const fragmentRefreshes = new Map<string, number>();

function read<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : fallback;
  } catch {
    return fallback;
  }
}
function write(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Storage may be unavailable, the value then lives for this run only.
  }
}

function initialTheme(): Theme {
  const saved = read<string | null>(THEME_KEY, null);
  if (saved === 'dark' || saved === 'light') return saved;
  return matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

export type HistoryPaging = { loading: boolean; error: boolean; cursor: string | null; refs: HistoryRef[]; livePending: boolean; version: number; refreshRequired?: boolean; updateRequired?: boolean };
const requestPage = (id: string, cursor: string | null) => transport.request({ type: 'GetSessionPage', session_id: id, cursor }, { timeoutMs: 30_000 });
const requestContent = (id: string, revision: string, contentId: string, offset: number) => transport.request({ type: 'GetSessionContent', session_id: id, revision, content_id: contentId, offset }, { timeoutMs: 30_000 });
const pageCache = new Map<string, { page: HistoryPage; live: Event[]; generation: number }>();
interface AppState {
  historyPaging: Record<string, HistoryPaging>;
  loadOlder(id: string): Promise<void>;
  retryHistory(id: string): void;
  /** Asks whether the evidence of the session's turns still holds for its files. `again`: even just after the last answer. */
  refreshEvidence(id: string, again?: boolean): Promise<void>;
  loadHistoryContent(id: string, ref: HistoryRef): Promise<void>;
  connection: ConnectionState;
  /** Folders known as projects: from sessions and from folders the user opened. */
  projects: string[];
  projectPath: string;
  providers: ProviderInfo[];
  /** Model lists by provider id, as last fetched. */
  models: Record<string, ModelInfo[]>;
  /** Models shown in the picker, by provider, as the core keeps the choice. */
  shown: Record<string, string[]>;
  /** Models that were new at the last load, by provider. */
  fresh: Record<string, string[]>;
  /** The model new sessions start with. */
  defaultModel: { provider_id: string; model: string } | null;
  /** The permission mode new sessions start in. */
  defaultMode: PermissionMode;
  /** Every known session, newest first. */
  summaries: SessionInfo[];
  /** Sessions whose history is loaded. */
  sessions: Record<string, SessionState>;
  externalSessions: Record<string, string>;
  activeId: string | null;
  view: View;
  theme: Theme;
  panelOpen: boolean;
  panelTab: PanelTab;
  changesFile: string | null;
  /** Width of the right panel in pixels, set by dragging its edge; null for the default. */
  panelWidth: number | null;
  setPanelWidth(width: number | null): void;
  /** The session list is folded away completely; it slides over the session while the pointer is at the left edge. */
  sidebarOff: boolean;
  setSidebarOff(off: boolean): void;
  /** The session list's width in pixels; null keeps the default. */
  sidebarWidth: number | null;
  setSidebarWidth(width: number | null): void;
  /** A failed command, shown as a toast until dismissed. */
  toast: string | null;
  /** Sessions whose history is being compacted on request. */
  compacting: string[];
  /** Changes when the language changes, so every string is drawn again. */
  localeVersion: number;
  /** Schedules of every session, soonest first. */
  schedules: Schedule[];
  /** `null` until loaded or when the core does not report them. */
  limitSettings: LimitSettings | null;
  /** What each session does right now and its tokens: for subagent rows. */
  activity: Record<string, { action: string; tokens_in: number; tokens_out: number }>;

  init(): Promise<void>;
  open(id: string): Promise<void>;
  openExternalSession(projectPath: string, tool: string, externalId: string, title: string): Promise<void>;
  /** On a phone: the session list is shown instead of the session. */
  mobileList: boolean;
  showList(): void;
  /** `agentId`: an external agent runs the session instead of Henia's own loop. `groupId`: the project group it starts in. */
  newSession(projectPath?: string, agentId?: string | null, groupId?: string): Promise<string | null>;
  addProject(path: string): void;
  setProject(path: string): void;
  removeProject(path: string): void;
  setView(view: View): void;
  toggleTheme(): void;
  setTheme(theme: Theme, fromHost?: boolean): void;
  /** The look of the space on screen: its theme and background, after the space or the shared setting changed. */
  syncLook(): void;
  setPanel(open: boolean, tab?: PanelTab, file?: string): void;
  send(text: string): Promise<boolean>;
  stop(): void;
  cancelQueued(queueId: string): void;
  /** `owner`: the session that asked, when not the active one (a subagent). */
  resolvePermission(requestId: string, decision: Decision, command?: string, owner?: string): Promise<void>;
  /** Answers a question of the agent; `null` skips it. `owner`: the session that asked, when not the open one. */
  answerQuestion(questionId: string, answer: string | null, owner?: string): Promise<void>;
  /** Loads a session's history without opening it: a subagent's own feed. */
  loadSession(id: string): void;
  setModel(providerId: string, model: string): void;
  /** The session whose engine is being changed, and which selector asked (`model` for the model). */
  engineBusy: Record<string, string>;
  /** Runs one change of the engine of the open session. A second one meanwhile is ignored; a failure ends it with a message. */
  changeEngine(selector: string, request: (sessionId: string) => Promise<unknown>): Promise<void>;
  setMode(mode: PermissionMode): void;
  loadProviders(): Promise<void>;
  /** The provider's models as the core keeps them; `refresh` asks the provider again. */
  loadModels(providerId: string, refresh?: boolean): Promise<ModelInfo[]>;
  setShown(providerId: string, ids: string[]): void;
  setDefaultModel(providerId: string, model: string): void;
  setDefaultMode(mode: PermissionMode): void;
  fail(error: unknown): void;
  setLanguage(setting: LocaleSetting): void;
  sendNow(queueId: string): void;
  /** Sends text into the running work at once: it is queued, then sent ahead. */
  sendTextNow(text: string): Promise<boolean>;
  editQueued(queueId: string, text: string): void;
  stopSubagent(agentId: string): void;
  messageSubagent(agentId: string, text: string): void;
  subagentToSession(agentId: string): void;
  /** Ends a limit wait now, optionally on another model first. */
  continueNow(model?: { provider_id: string; model: string }): void;
  cancelWait(): void;
  createSchedule(schedule: Omit<NewSchedule, 'session_id'>): Promise<boolean>;
  cancelSchedule(scheduleId: string): Promise<boolean>;
  /** A task with its own session field: the active session when empty. */
  createTask(schedule: NewSchedule): Promise<boolean>;
  updateSchedule(scheduleId: string, schedule: NewSchedule): Promise<boolean>;
  pauseSchedule(scheduleId: string, paused: boolean): Promise<boolean>;
  runScheduleNow(scheduleId: string): Promise<boolean>;
  /** The task editor over the window: a new task, or the one being changed. */
  taskEditor: TaskEditorState | null;
  openTaskEditor(state: TaskEditorState | null): void;
  /** The session whose title is being edited in place, in the sidebar or the header. */
  renaming: { id: string; where: 'side' | 'head' } | null;
  startRename(id: string | null, where?: 'side' | 'head'): void;
  renameSession(id: string, title: string): Promise<boolean>;
  loadLimitSettings(): Promise<void>;
  setLimitSettings(settings: LimitSettings): void;
  /** Summarizes the older history going to the model now, or before the next step of a running turn. */
  compactNow(): void;
  /** The session the delete dialog asks about, with what the core says goes with it. */
  deleting: { id: string; preview: DeletePreview | null } | null;
  askDelete(id: string | null): void;
  /** `force`: copies holding work not merged go too. */
  deleteSession(id: string, force: boolean): Promise<void>;
  /** A session deleted or archived moments ago, offered back on a toast. */
  undo: Undo | null;
  undoLast(): Promise<void>;
  archiveSession(id: string): Promise<void>;
  unarchiveSession(id: string): Promise<void>;
  archiveOpen: boolean;
  showArchive(open: boolean): void;
}

export interface Undo {
  kind: 'deleted' | 'archived';
  id: string;
  title: string;
  /** How long the toast offers it back, in milliseconds from when it shows. */
  ms: number;
  wasActive: boolean;
}

/** How long the toast offers an archived session back. */
const UNDO_ARCHIVE_MS = 6000;
/** The toast goes this much before the core's window ends, so a late click still works. */
const UNDO_MARGIN_MS = 1500;

/** Listed in the sidebar and the palette: not archived, not being deleted. */
export const listed = (s: SessionInfo) => !s.archived_at && !s.deleted_at;

/** The session and every session started from it. */
export function familyOf(summaries: SessionInfo[], id: string): Set<string> {
  const ids = new Set([id]);
  for (let grew = true; grew; ) {
    grew = false;
    for (const s of summaries) {
      if (s.parent_id && ids.has(s.parent_id) && !ids.has(s.id)) {
        ids.add(s.id);
        grew = true;
      }
    }
  }
  return ids;
}

/** A task that events start has no time: it comes after the ones that have. */
const nextRun = (s: Schedule) => (s.kind.type === 'event' ? Number.MAX_SAFE_INTEGER : s.next_run);
export const bySoonest = (a: Schedule, b: Schedule) => nextRun(a) - nextRun(b);

/** Events that arrive while a session history is loading. */
const loading = new Map<string, Event[]>();
const loads = new Map<string, Promise<void>>();
const reloadHistory = new Set<string>();
let loadGeneration = 0;
let started = false;

const byUpdate = (a: SessionInfo, b: SessionInfo) => b.updated_at - a.updated_at;
/** Sessions where the user closed the panel: a new plan does not open it again there. */
const closedHere = new Set<string>();

function upsert(list: SessionInfo[], s: SessionInfo): SessionInfo[] {
  const i = list.findIndex((x) => x.id === s.id);
  if (i >= 0 && list[i].updated_at > s.updated_at) return list;
  return (i >= 0 ? list.map((x) => (x.id === s.id ? s : x)) : [s, ...list]).sort(byUpdate);
}

const withProject = (projects: string[], path: string) => (path && !projects.includes(path) && !read<string[]>(HIDDEN_PROJECTS_KEY, []).includes(path) ? [...projects, path] : projects);

/** Answers about the evidence of a session, shared for a moment. */
const evidenceReads = new Map<string, Promise<void>>();
const EVIDENCE_FRESH_MS = 1_000;

export const useApp = create<AppState>((set, get) => {
  const applyLocal = (sessionId: string, e: LocalEvent) =>
    set((st) => (st.sessions[sessionId] ? { sessions: { ...st.sessions, [sessionId]: reduce(st.sessions[sessionId], e, Date.now()) } } : st));

  const applyEvent = (sessionId: string, e: Event) => {
    // Deleted: out of every list at once. Brought back, it comes as a new session.
    if (e.type === 'SessionUpdated' && e.session.deleted_at) {
      drop(new Set([e.session.id]));
      return;
    }
    if (e.type === 'ScheduleUpdated') set((st) => ({ schedules: [...st.schedules.filter((x) => x.id !== e.schedule.id), e.schedule].sort(bySoonest) }));
    if (e.type === 'ScheduleRemoved') set((st) => ({ schedules: st.schedules.filter((x) => x.id !== e.schedule_id) }));
    if (e.type === 'ToolCallStarted' || e.type === 'UsageRecorded' || e.type === 'TurnFinished') {
      set((st) => {
        const a = st.activity[sessionId] ?? { action: '', tokens_in: 0, tokens_out: 0 };
        const next =
          e.type === 'ToolCallStarted'
            ? { ...a, action: describeAgentCall(e.name, e.arguments, e.title, e.kind).title }
            : e.type === 'UsageRecorded'
              ? { ...a, tokens_in: e.session_total.input_tokens, tokens_out: e.session_total.output_tokens }
              : { ...a, action: '' };
        return { activity: { ...st.activity, [sessionId]: next } };
      });
    }
    // A subagent's question goes into its parent's feed, named after the subagent.
    const child = get().summaries.find((s) => s.id === sessionId);
    if (e.type === 'PermissionRequested' && child?.kind === 'subagent' && child.parent_id) {
      applyLocal(child.parent_id, { type: 'ChildPermission', request: e.request, from: child.title, owner: child.id });
    }
    if (e.type === 'InputDelivered' && e.queue_id) {
      const queueId = e.queue_id;
      setTimeout(() => applyLocal(sessionId, { type: 'QueueDropped', queue_id: queueId }), DELIVERED_MS);
    }
    // A plan appearing in the open session shows itself, unless the user closed the panel here.
    if (!remoteClient && e.type === 'PlanUpdated' && e.plan.length && sessionId === get().activeId && !get().panelOpen && !closedHere.has(sessionId)) {
      const before = get().sessions[sessionId]?.plan.length ?? 0;
      if (!before) get().setPanel(true, 'plan');
    }
    // The conversation was edited, retried, rolled back or switched: draw it again.
    if (e.type === 'HistoryChanged') {
      if (loading.has(sessionId)) { reloadHistory.add(sessionId); pageCache.delete(sessionId); }
      if (get().sessions[sessionId] && !loading.has(sessionId)) void load(sessionId).catch(() => undefined);
      return;
    }
    const cachedPage = pageCache.get(sessionId);
    if (cachedPage && !loading.has(sessionId)) cachedPage.live.push(e);
    const pending = loading.get(sessionId);
    if (pending) {
      // History in the snapshot already holds what was stored; fragments sent before it
      // are part of the streamed message in the snapshot. Keep only the rest.
      pending.push(e);
      return;
    }
    set((st) => {
      const current = st.sessions[sessionId];
      if (!current) {
        if (e.type !== 'SessionUpdated') return st;
        const summaries = upsert(st.summaries, e.session);
        return { summaries, ...(remoteClient && !spaceClient ? { projects: [...new Set(summaries.filter((s) => !s.parent_id && listed(s)).map((s) => s.project_path))] } : {}) };
      }
      const next = reduce(current, e, Date.now());
      if (next.fragmentPending?.length || next.fragmentOverflow) queueMicrotask(() => refreshFragments(sessionId));
      return {
        sessions: { ...st.sessions, [sessionId]: next },
        summaries: next.summary === current.summary ? st.summaries : upsert(st.summaries, next.summary),
      };
    });
  };

  const call = async <T,>(work: () => Promise<T>): Promise<T | null> => {
    try {
      return await work();
    } catch (error) {
      get().fail(error);
      return null;
    }
  };

  const load = (id: string): Promise<void> => {
    const pending = loads.get(id);
    if (pending) return pending;
    const generation = loadGeneration;
    const work = (async () => {
      pageCache.delete(id);
      const buffer: Event[] = [...(get().sessions[id]?.fragmentPending ?? [])];
      loading.set(id, buffer);
      try {
        paging(id, { loading: true, error: false, refreshRequired: false, updateRequired: false });
        const { page } = await requestPage(id, null);
        if (generation !== loadGeneration || reloadHistory.has(id)) return;
        if (!page) throw Error('history_page');
        pageCache.set(id, { page, live: buffer, generation });
        drawPage(id);
      } catch (error) {
        if (generation === loadGeneration) paging(id, { loading: false, error: true, updateRequired: error instanceof Error && /unknown (variant|command)|unsupported command|native-runtime-required/i.test(error.message) });
      } finally {
        if (loading.get(id) === buffer) loading.delete(id);
      }
      if (generation !== loadGeneration) return;
      const asking = get().summaries.filter((s) => s.parent_id === id && s.kind === 'subagent' && s.state === 'waiting_for_user');
      for (const child of asking) {
        try {
          const { page } = await requestPage(child.id, null);
          if (generation !== loadGeneration) return;
          if (!page) continue;
          if (page.snapshot_ref) {
            pageCache.set(child.id, { page, live: [], generation });
            drawPage(child.id);
            continue;
          }
          const session = page.session;
          if (generation !== loadGeneration) return;
          if (session.pending_permission) applyLocal(id, { type: 'ChildPermission', request: session.pending_permission, from: child.title, owner: child.id });
        } catch {
          if (generation !== loadGeneration) return;
        }
      }
    })().finally(() => {
      if (loads.get(id) === work) loads.delete(id);
      if (reloadHistory.delete(id) && generation === loadGeneration) void load(id);
      else if (generation === loadGeneration) queueMicrotask(() => refreshFragments(id));
    });
    loads.set(id, work);
    return work;
  };

  const paging = (id: string, patch: Partial<HistoryPaging>) => set(st => ({ historyPaging: { ...st.historyPaging,
    [id]: { ...(st.historyPaging[id] ?? { loading: false, error: false, cursor: null, refs: [], livePending: false, version: 0 }), ...patch } } }));
  const drawPage = (id: string, preserveLive = false) => {
    const cache = pageCache.get(id);
    if (!cache || cache.generation !== loadGeneration) return;
    const { page, live } = cache;
    const refs = [...new Map([...page.entries.flatMap(e => e.deferred ? [e.deferred] : []), ...page.deferred_messages, ...(page.snapshot_ref ? [page.snapshot_ref] : [])]
      .map(ref => [ref.kind === 'message' && ref.message_id ? `message:${ref.message_id}` : ref.id, ref])).values()];
    if (!page.snapshot_ref) {
      let state = fromPage(page.session, page.entries, live, page.checkpoints, page.message_order, page.deferred_messages);
      const current = get().sessions[id];
      if (preserveLive && current) {
        const assistants = new Map(current.items.flatMap(item => item.type === 'assistant' ? [[item.id, item] as const] : []));
        const permissions = new Map(current.items.flatMap(item => item.type === 'permission' ? [[item.id, item] as const] : []));
        const ids = new Set(state.items.map(item => item.id));
        state = { ...state, summary: current.summary, queued: current.queued, queue_done: current.queue_done, plan: current.plan,
          items: [...state.items.map(item => {
            if (item.type === 'permission') return permissions.get(item.id) ?? item;
            if (item.type === 'assistant') {
              const live = assistants.get(item.id);
              if (live && live.text.startsWith(item.text) && live.reasoning.startsWith(item.reasoning)) return live;
            }
            return item;
          }),
            ...[...permissions.values()].filter(item => !ids.has(item.id) && item.decision === null)] };
      }
      set(st => ({ sessions: { ...st.sessions, [id]: state }, summaries: upsert(st.summaries, state.summary) }));
      if (page.session.info.parent_id && page.session.pending_permission) {
        applyLocal(page.session.info.parent_id, { type: 'ChildPermission', request: page.session.pending_permission,
          from: page.session.info.title, owner: id });
      }
    }
    paging(id, { loading: false, error: false, cursor: page.cursor, refs, livePending: !!page.snapshot_ref,
      version: (get().historyPaging[id]?.version ?? 0) + 1 });
  };
  const refreshFragments = (id: string) => {
    if (!(get().sessions[id]?.fragmentPending?.length || get().sessions[id]?.fragmentOverflow) || loads.has(id)) return;
    const attempts = fragmentRefreshes.get(id) ?? 0;
    if (attempts >= 2) { paging(id, { loading: false, error: true, refreshRequired: true }); return; }
    fragmentRefreshes.set(id, attempts + 1);
    void load(id);
  };
  const older = async (id: string) => {
    const cache = pageCache.get(id);
    if (!cache?.page.cursor || get().historyPaging[id]?.loading) return;
    const cursor = cache.page.cursor;
    paging(id, { loading: true, error: false, refreshRequired: false, updateRequired: false });
    try {
      const { page } = await requestPage(id, cursor);
      if (pageCache.get(id) !== cache || cache.generation !== loadGeneration) return;
      if (!page || page.revision !== cache.page.revision) throw Error('history_changed');
      const messages = new Map([...page.session.messages, ...cache.page.session.messages].map(message => [message.id, message]));
      const entries = new Map(cache.page.entries.map(entry => [entry.index, entry]));
      for (const entry of page.entries) {
        const current = entries.get(entry.index);
        if (!current || (!current.event && entry.event)) entries.set(entry.index, entry);
      }
      const checkpoints = new Map(cache.page.checkpoints.map(seed => [seed.message_id, seed]));
      for (const seed of page.checkpoints) {
        const current = checkpoints.get(seed.message_id);
        if (!current || (seed.before_index !== null && (current.before_index === null || BigInt(seed.before_index) < BigInt(current.before_index)))) checkpoints.set(seed.message_id, seed);
      }
      cache.page = { ...cache.page, entries: [...entries.values()], cursor: page.cursor,
        message_order: [...new Set([...page.message_order, ...cache.page.message_order])], checkpoints: [...checkpoints.values()],
        deferred_messages: [...new Map([...page.deferred_messages, ...cache.page.deferred_messages]
          .filter(ref => !ref.message_id || !messages.has(ref.message_id)).map(ref => [ref.message_id ?? ref.id, ref])).values()],
        session: { ...cache.page.session, messages: [...messages.values()] } };
      drawPage(id, true);
      if (get().sessions[id]?.fragmentPending?.length || get().sessions[id]?.fragmentOverflow) queueMicrotask(() => refreshFragments(id));
    } catch (error) {
      if (pageCache.get(id) === cache && cache.generation === loadGeneration) paging(id, { loading: false, error: true, refreshRequired: error instanceof Error && /history_changed|content_changed/.test(error.message) });
    }
  };
  const hydrate = async (id: string, ref: HistoryRef) => {
    const cache = pageCache.get(id);
    if (!cache || get().historyPaging[id]?.loading) return;
    paging(id, { loading: true, error: false, refreshRequired: false, updateRequired: false });
    try {
      const chunks: Uint8Array[] = [];
      let offset = 0;
      for (;;) {
        const { content } = await requestContent(id, cache.page.revision, ref.id, offset);
        if (pageCache.get(id) !== cache || cache.generation !== loadGeneration) return;
        if (!content || content.total_bytes !== ref.bytes || content.sha256 !== ref.sha256) throw Error('content_changed');
        const bytes = Uint8Array.from(atob(content.data_base64), c => c.charCodeAt(0));
        if (!bytes.length || bytes.length > 262144 || offset + bytes.length > ref.bytes) throw Error('content_size');
        chunks.push(bytes); offset += bytes.length;
        if (content.next_offset === null) break;
        if (content.next_offset !== offset) throw Error('content_offset');
      }
      if (offset !== ref.bytes) throw Error('content_size');
      const bytes = new Uint8Array(offset); let position = 0;
      for (const chunk of chunks) { bytes.set(chunk, position); position += chunk.length; }
      const sha = [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))].map(n => n.toString(16).padStart(2, '0')).join('');
      if (sha !== ref.sha256 || pageCache.get(id) !== cache || cache.generation !== loadGeneration) throw Error('content_changed');
      const value = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(bytes));
      if (ref.kind === 'message' && value.id !== ref.message_id) throw Error('content_changed');
      if (ref.kind === 'snapshot' && value.info?.id !== id) throw Error('content_changed');
      if (ref.kind === 'snapshot') {
        const messages = new Map(cache.page.session.messages.map(message => [message.id, message]));
        for (const message of value.messages) messages.set(message.id, message);
        cache.page = { ...cache.page, session: { ...value, messages: [...messages.values()] }, snapshot_ref: null };
      }
      else if (ref.kind === 'message') cache.page.session = { ...cache.page.session, messages: [...cache.page.session.messages.filter(m => m.id !== ref.message_id), value] };
      else cache.page.entries = cache.page.entries.map(entry => entry.deferred?.id === ref.id || (entry.deferred?.kind === ref.kind && entry.deferred.sha256 === ref.sha256)
        ? { ...entry, event: value, deferred: null } : entry);
      cache.page.deferred_messages = cache.page.deferred_messages.filter(item => item.id !== ref.id && !(ref.kind === 'message' && item.message_id === ref.message_id));
      drawPage(id, ref.kind !== 'snapshot');
    } catch (error) {
      if (pageCache.get(id) === cache && cache.generation === loadGeneration) paging(id, { loading: false, error: true, refreshRequired: error instanceof Error && /history_changed|content_changed/.test(error.message) });
    }
  };
  const active = () => get().activeId;

  /** Opens another session when the open one goes away. */
  const leave = (ids: Set<string>) => {
    const { activeId, summaries, projectPath } = get();
    if (!activeId || !ids.has(activeId)) return;
    const next = summaries.find((s) => !ids.has(s.id) && listed(s) && !s.parent_id && s.project_path === projectPath);
    if (next) void get().open(next.id);
    else {
      set({ activeId: null });
      saveWorkspace((w) => (w.activeId = null));
    }
  };

  const drop = (ids: Set<string>) => {
    leave(ids);
    // Terminals opened in a deleted session's own copy: the folder goes with it. Terminals
    // in the project folder are the user's and stay.
    const copies = new Set(get().summaries.filter((s) => ids.has(s.id) && s.workspace_id).map((s) => s.project_path));
    for (const tab of useTerminals.getState().tabs) if (copies.has(tab.cwd)) useTerminals.getState().close(tab.key);
    set((st) => {
      const sessions = { ...st.sessions };
      for (const id of ids) delete sessions[id];
      return { summaries: st.summaries.filter((s) => !ids.has(s.id)), sessions };
    });
  };

  let undoTimer: ReturnType<typeof setTimeout> | undefined;
  const offerUndo = (undo: Undo) => {
    clearTimeout(undoTimer);
    set({ undo });
    undoTimer = setTimeout(() => set((st) => (st.undo === undo ? { undo: null } : st)), undo.ms);
  };

  /** The core's catalog: models still listed, the chosen ones (also those dropped), the new ones. */
  const applyCatalog = (catalog: ModelCatalog) => {
    const id = catalog.provider_id;
    const models = catalog.models.filter((m) => !m.removed).map((m) => m.info);
    set((s) => ({
      models: { ...s.models, [id]: models },
      shown: { ...s.shown, [id]: catalog.models.filter((m) => m.enabled).map((m) => m.info.id) },
      fresh: { ...s.fresh, [id]: catalog.models.filter((m) => m.is_new).map((m) => m.info.id) },
    }));
    return models;
  };

  /** After a reconnect nothing local can be trusted: list and reload what is open. */
  const resync = async () => {
    const generation = loadGeneration;
    const { sessions } = await transport.request({ type: 'ListSessions' }, { timeoutMs: 30_000 });
    if (generation !== loadGeneration) return;
    set({ summaries: sessions.slice().sort(byUpdate), ...(remoteClient && !spaceClient ? { projects: [...new Set(sessions.filter((s) => !s.parent_id && listed(s)).map((s) => s.project_path))] } : {}) });
    const active = get().activeId;
    set((st) => ({ sessions: active && st.sessions[active] ? { [active]: st.sessions[active] } : {} }));
    if (active) await load(active);
  };

  return {
    historyPaging: {},
    loadOlder: older,
    loadHistoryContent: hydrate,
    retryHistory(id) { fragmentRefreshes.delete(id); void load(id); },
    refreshEvidence(id, again) {
      const asked = evidenceReads.get(id);
      if (asked && !again) return asked;
      const project_path = get().sessions[id]?.summary.project_path;
      if (project_path === undefined) return Promise.resolve();
      // Every card of the feed asks as it appears: one answer is for all of them. A core
      // that cannot tell leaves the cards saying that it is not known.
      const read = transport.request({ type: 'GetQuality', project_path, session_id: id })
        .then((r) => { if (r.evidence?.length) applyLocal(id, { type: 'EvidenceRead', evidence: r.evidence }); }, () => undefined)
        .finally(() => setTimeout(() => evidenceReads.delete(id), EVIDENCE_FRESH_MS));
      evidenceReads.set(id, read);
      return read;
    },
    connection: 'connecting',
    projects: read<string[]>(PROJECTS_KEY, []),
    projectPath: '',
    providers: [],
    models: {},
    shown: {},
    fresh: {},
    defaultModel: read<{ provider_id: string; model: string } | null>(DEFAULT_KEY, null),
    defaultMode: read<PermissionMode>(MODE_KEY, 'ask'),
    summaries: [],
    sessions: {},
    externalSessions: read<Record<string, string>>('henia.space.imports', {}),
    activeId: null,
    view: 'session',
    theme: initialTheme(),
    // Closed on the first run: the conversation and the input field come first.
    panelOpen: restored.panelOpen ?? false,
    panelTab: PANEL_TABS.includes(restored.panelTab as PanelTab) ? (restored.panelTab as PanelTab) : 'plan',
    panelWidth: restored.panelWidth,
    setPanelWidth(panelWidth) {
      set({ panelWidth });
      saveWorkspace((w) => (w.panelWidth = panelWidth));
    },
    sidebarWidth: (() => { const w = read<number | null>(SIDEBAR_WIDTH_KEY, null); return typeof w === 'number' && w >= 200 && w <= 1200 ? w : null; })(),
    setSidebarWidth(sidebarWidth) {
      set({ sidebarWidth });
      write(SIDEBAR_WIDTH_KEY, sidebarWidth);
    },
    sidebarOff: read<boolean>(SIDEBAR_KEY, false) === true,
    setSidebarOff(sidebarOff) {
      set({ sidebarOff });
      write(SIDEBAR_KEY, sidebarOff);
    },
    changesFile: null,
    toast: null,
    compacting: [],
    localeVersion: 0,
    schedules: [],
    limitSettings: null,
    activity: {},

    async init() {
      // StrictMode runs effects twice in development: start only once.
      if (started) return;
      started = true;
      if (spaceClient) useSpaceHistory.subscribe((next, previous) => {
        if (next.projects === previous.projects) return;
        const before = read<string[]>('henia.space.projects', previous.projects.map(project => project.path));
        const incoming = next.projects.map(project => project.path).filter(path => typeof path === 'string');
        const hidden = read<string[]>(HIDDEN_PROJECTS_KEY, []);
        const projects = [...new Set([...get().projects.filter(path => !before.includes(path)), ...incoming.filter(path => !hidden.includes(path))])];
        write('henia.space.projects', incoming);
        write(PROJECTS_KEY, projects);
        set({ projects });
      });
      transport.subscribe(applyEvent);
      let wasOpen = false;
      transport.onState((state) => {
        if (state !== 'open') { loadGeneration++; loading.clear(); loads.clear(); }
        set({ connection: state });
        if (state === 'open' && wasOpen) void resync().catch(get().fail);
        if (state === 'open') wasOpen = true;
      });
      // A window made narrow folds the panel away; widening it does not open it again.
      matchMedia(NARROW).addEventListener('change', (m) => m.matches && set({ panelOpen: false }));
      reach('load');
      const initialized = await call(async () => {
        // A phone through the relay works in sessions: no schedules or first run. It lists the
        // providers to pick a session's model, never to change them.
        const [{ sessions }, { schedules }] = await Promise.all([
          transport.request({ type: 'ListSessions' }),
          remoteClient ? { schedules: [] } : transport.request({ type: 'ListSchedules', session_id: null }),
          // A phone in a workspace may not read its providers (it cannot change the model there).
          remoteClient ? (spaceClient ? undefined : get().loadProviders().catch(() => undefined)) : get().loadProviders(),
        ]);
        set({ schedules: schedules.slice().sort(bySoonest) });
        const sorted = sessions.slice().sort(byUpdate);
        let projects = get().projects;
        if (remoteClient && !spaceClient) {
          // A phone lists the host's projects, including projects added since pairing.
          projects = [...new Set(sorted.filter((s) => !s.parent_id && listed(s)).map((s) => s.project_path))];
        } else if (!read<boolean>(MANAGED_PROJECTS_KEY, false)) {
          // One migration for versions that inferred project folders from every session.
          // Afterwards only explicit folder selection changes the list.
          const saved = read<string[] | null>(PROJECTS_KEY, null);
          projects = withoutCopyProjects(saved ?? sorted.filter((s) => !s.parent_id && listed(s)).reduce((p, s) => withProject(p, s.project_path), projects), sorted);
          write(PROJECTS_KEY, projects);
          write(MANAGED_PROJECTS_KEY, true);
        }
        const shown = sorted.filter((s) => listed(s) && projects.includes(sessionProject(s, sorted)));
        set({ summaries: sorted, projects, projectPath: shown[0] ? sessionProject(shown[0], sorted) : projects[0] ?? '' });
        const setup = readSetup();
        if (!remoteClient && !spaceClient && ((!sorted.length && !projects.length) || (setup && !setup.done && setup.step !== 'welcome'))) return set({ view: 'welcome' });
        if (spaceClient) {
          const previous = shown.find((s) => s.id === restored.activeId);
          if (previous) { await get().open(previous.id); return; }
          const preferred = read<string>('henia.space.preferredProject', '');
          if (preferred && projects.includes(preferred)) {
            const choices = shown.filter((s) => sessionProject(s, sorted) === preferred);
            set({ projectPath: preferred, view: 'session' });
            if (choices.length) await get().open(choices.find((s) => s.id === restored.activeId)?.id ?? choices[0].id);
            return;
          }
        }
        if (!shown.length) return set({ view: 'session' });
        const wanted = new URLSearchParams(location.search).get('session') ?? restored.activeId;
        await get().open(shown.find((s) => s.id === wanted)?.id ?? shown[0].id);
      });
      // One session that does not open says so in its own feed: the space and its other sessions stay.
      const active = get().activeId;
      if (spaceClient && (initialized === null || (active && !get().sessions[active] && !get().historyPaging[active]?.error))) {
        failStart(get().toast ?? t('space.connectionClosed'));
        return;
      }
      // Loaded, or a local failure is shown on screen: either way the window is ready.
      finish();
    },

    mobileList: true,
    showList: () => set({ mobileList: true }),

    async open(id) {
      const summary = get().summaries.find((s) => s.id === id);
      set({ activeId: id, view: 'session', changesFile: null, mobileList: false, projectPath: summary ? sessionProject(summary, get().summaries) : get().projectPath });
      saveWorkspace((w) => (w.activeId = id));
      const waits = summary?.state === 'waiting_for_user' || get().summaries.some((s) => s.parent_id === id && s.kind === 'subagent' && s.state === 'waiting_for_user');
      if (waits) revealWaiting(id);
      if (get().sessions[id]) return;
      await call(() => load(id));
    },

    async openExternalSession(projectPath, tool, externalId, title) {
      const { agents } = await transport.request({ type: 'DetectAgents' });
      const agent = usableAgents(agents).find((a) => a.id === `${tool}-acp`);
      if (!agent) throw new Error(t('space.noChatEngine'));
      const result = await transport.request({ type: 'OpenExternalSession', project_path: projectPath, agent_id: agent.id, external_id: externalId, title });
      const info = result.session.info;
      const externalSessions = { ...get().externalSessions, [externalId]: info.id };
      write('henia.space.imports', externalSessions);
      set((st) => ({ externalSessions, summaries: upsert(st.summaries, info), sessions: { ...st.sessions, [info.id]: fromSnapshot(result.session) } }));
      await get().open(info.id);
    },

    async newSession(projectPath, agentId, groupId) {
      const path = projectPath ?? get().projectPath;
      const ownEngine = agentId === null;
      if (ownEngine) agentId = undefined;
      if (spaceClient && !ownEngine && !agentId) {
        const detected = await call(() => transport.request({ type: 'DetectAgents' }));
        if (!detected) return null;
        const agents = usableAgents(detected.agents);
        const active = get().sessions[get().activeId ?? '']?.summary.engine.agent_id;
        const preferred = active ?? read<string | null>('henia.space.lastAgent', null);
        agentId = agents.find((a) => a.id === preferred)?.id ?? agents[0]?.id;
        if (!agentId) { get().fail(t('space.noChatEngine')); return null; }
      }
      const created = await call(() => transport.request({ type: 'CreateSession', project_path: path, agent_id: agentId ?? null, group_id: groupId ?? null }));
      if (!created) return null;
      if (spaceClient && agentId) write('henia.space.lastAgent', agentId);
      let state = fromSnapshot(created.session);
      const id = state.summary.id;
      if (spaceClient && agentId) {
        await call(() => transport.request({ type: 'ListSessionModels', session_id: id }));
        const ready = await call(() => requestPage(id, null));
        if (ready?.page && !ready.page.snapshot_ref) state = fromPage(ready.page.session, ready.page.entries, [], ready.page.checkpoints, ready.page.message_order, ready.page.deferred_messages);
      }
      const d = get().defaultModel;
      if (!agentId && d && (state.summary.provider_id !== d.provider_id || state.summary.model !== d.model)) {
        await call(() => transport.request({ type: 'SetModel', session_id: id, provider_id: d.provider_id, model: d.model }));
        state = { ...state, summary: { ...state.summary, provider_id: d.provider_id, model: d.model } };
      }
      const mode = get().defaultMode;
      if (state.summary.permission_mode !== mode) {
        await call(() => transport.request({ type: 'SetPermissionMode', session_id: id, mode }));
        state = { ...state, summary: { ...state.summary, permission_mode: mode } };
      }
      get().addProject(state.summary.project_path);
      set((st) => ({
        sessions: { ...st.sessions, [id]: state },
        summaries: upsert(st.summaries, state.summary),
        activeId: id,
        view: 'session',
        projectPath: state.summary.project_path,
        // A new session starts with the conversation only.
        panelOpen: false,
      }));
      saveWorkspace((w) => {
        w.activeId = id;
        w.panelOpen = false;
      });
      return id;
    },

    addProject(path) {
      write(HIDDEN_PROJECTS_KEY, read<string[]>(HIDDEN_PROJECTS_KEY, []).filter((p) => p !== path));
      const projects = withProject(get().projects, path);
      write(PROJECTS_KEY, projects);
      set({ projects });
      get().setProject(path);
    },
    setProject(projectPath) {
      if (spaceClient) tellSpaceHost('project', { path: projectPath });
      const active = get().summaries.find((s) => s.id === get().activeId && s.project_path === projectPath && listed(s));
      const next = active ?? get().summaries.find((s) => s.project_path === projectPath && !s.parent_id && listed(s));
      set({ projectPath, activeId: next?.id ?? null, view: 'session', changesFile: null, mobileList: false });
      saveWorkspace((w) => (w.activeId = next?.id ?? null));
      if (next) void get().open(next.id);
    },
    removeProject(path) {
      const projects = get().projects.filter((p) => p !== path);
      write(PROJECTS_KEY, projects);
      write(HIDDEN_PROJECTS_KEY, [...new Set([...read<string[]>(HIDDEN_PROJECTS_KEY, []), path])]);
      set({ projects });
      if (get().projectPath === path) get().setProject(projects[0] ?? '');
    },
    setView: (view) => set({ view }),

    toggleTheme() {
      const theme = get().theme === 'dark' ? 'light' : 'dark';
      get().setTheme(theme);
      feature('theme_switch');
    },
    setTheme(theme, fromHost = false) {
      if (fromHost) applyTheme(theme);
      if (theme === get().theme) return;
      if (!fromHost) applyTheme(theme, !!spaceClient);
      saveTheme(spaceClient ? null : effectiveScope(), theme);
      set({ theme });
      if (spaceClient && !fromHost) tellSpaceHost('theme', { theme });
    },
    syncLook() {
      if (spaceClient) return;
      const { theme } = lookOf(effectiveScope());
      applyTheme(theme);
      if (theme !== get().theme) set({ theme });
    },

    setPanel(panelOpen, panelTab, file) {
      const id = get().activeId;
      if (id && !panelOpen) closedHere.add(id);
      set((st) => ({ panelOpen, panelTab: panelTab ?? st.panelTab, changesFile: file ?? st.changesFile }));
      saveWorkspace((w) => {
        w.panelOpen = panelOpen;
        w.panelTab = get().panelTab;
      });
    },

    async send(text) {
      if (get().historyPaging[get().activeId ?? '']?.livePending) return false;
      const id = active();
      if (id) {
        followFeed(id);
        return (await call(() => transport.request({ type: 'SendMessage', session_id: id, text }, { timeoutMs: 30_000 }))) !== null;
      }
      return false;
    },
    stop() {
      const id = active();
      if (id) void call(() => transport.request({ type: 'Stop', session_id: id }));
    },
    cancelQueued(queue_id) {
      const id = active();
      if (id) void call(() => transport.request({ type: 'CancelQueued', session_id: id, queue_id }));
    },
    async answerQuestion(question_id, answer, owner) {
      const id = owner ?? active();
      if (!id) return;
      try {
        await transport.request({ type: 'AnswerQuestion', session_id: id, question_id, answer });
        set((st) => st.sessions[id] ? ({ sessions: { ...st.sessions, [id]: reduce(st.sessions[id], { type: 'QuestionClosed', question_id }, Date.now()) } }) : st);
      } catch (error) {
        get().fail(error);
        throw error;
      }
    },
    async resolvePermission(request_id, decision, command, owner) {
      if (get().historyPaging[owner ?? get().activeId ?? '']?.livePending) throw Error(t('feed.historyLivePending'));
      const asker = owner ?? active();
      if (!asker) return;
      const wire =
        decision === 'deny'
          ? ({ type: 'Deny' } as const)
          : decision === 'allow_always'
            ? ({ type: 'AllowAlways', prefix: null } as const)
            : decision === 'modify' && command
              ? ({ type: 'Modify', command } as const)
              : ({ type: 'AllowOnce' } as const);
      try {
        // On the phone, allowing needs the face, fingerprint or PIN of its owner first.
        if (remoteClient && wire.type !== 'Deny' && !(await confirmPresence())) return;
        await transport.request({ type: 'ResolvePermission', session_id: asker, request_id, decision: wire });
        // Only an ACK settles the original card; an invalidated cache stays absent.
        answeredRequests.add(request_id);
        // The card is in the asker's feed and, for a subagent, in its parent's.
        set((st) => {
          const shown = Object.entries(st.sessions).filter(([, s]) => s.items.some((it) => it.type === 'permission' && it.id === request_id));
          return shown.length ? { sessions: { ...st.sessions, ...Object.fromEntries(shown.map(([id, s]) => [id, reduce(s, { type: 'PermissionAnswered', request_id, decision }, Date.now())])) } } : st;
        });
      } catch (error) {
        get().fail(error);
        throw error;
      }
    },
    setModel(provider_id, model) {
      void get().changeEngine('model', (id) => transport.request({ type: 'SetModel', session_id: id, provider_id, model }));
    },
    engineBusy: {},
    async changeEngine(selector, request) {
      const id = active();
      if (!id || get().engineBusy[id]) return;
      set((st) => ({ engineBusy: { ...st.engineBusy, [id]: selector } }));
      try {
        await request(id);
      } catch (error) {
        get().fail(error);
      } finally {
        set((st) => { const rest = { ...st.engineBusy }; delete rest[id]; return { engineBusy: rest }; });
      }
    },
    setMode(mode) {
      const id = active();
      if (id) void call(() => transport.request({ type: 'SetPermissionMode', session_id: id, mode }));
    },
    async loadProviders() {
      const { providers } = await transport.request({ type: 'ListProviders' });
      set({ providers });
    },
    async loadModels(provider_id, refresh = false) {
      let { catalog } = await transport.request({ type: 'GetModelCatalog', provider_id });
      if (refresh || catalog.fetched_at === null) ({ catalog } = await transport.request({ type: 'RefreshModels', provider_id }));
      return applyCatalog(catalog);
    },
    setDefaultMode(mode) {
      write(MODE_KEY, mode);
      set({ defaultMode: mode });
    },
    setDefaultModel(provider_id, model) {
      const defaultModel = { provider_id, model };
      write(DEFAULT_KEY, defaultModel);
      set({ defaultModel });
    },
    setShown(provider_id, ids) {
      const before = new Set(get().shown[provider_id] ?? []);
      const after = new Set(ids);
      set((s) => ({ shown: { ...s.shown, [provider_id]: ids } }));
      const on = ids.filter((id) => !before.has(id));
      const off = [...before].filter((id) => !after.has(id));
      void call(async () => {
        if (on.length) applyCatalog((await transport.request({ type: 'SetModelsEnabled', provider_id, models: on, enabled: true })).catalog);
        if (off.length) applyCatalog((await transport.request({ type: 'SetModelsEnabled', provider_id, models: off, enabled: false })).catalog);
      });
    },
    setLanguage(setting) {
      setLocale(setting);
      set((st) => ({ localeVersion: st.localeVersion + 1 }));
    },
    async sendTextNow(text) {
      if (get().historyPaging[get().activeId ?? '']?.livePending) return false;
      const id = active();
      if (id) {
        followFeed(id);
        return (await call(() => transport.request({ type: 'SendMessage', session_id: id, text, delivery: 'now' }, { timeoutMs: 30_000 }))) !== null;
      }
      return false;
    },
    sendNow(queue_id) {
      const id = active();
      if (!id) return;
      followFeed(id);
      applyLocal(id, { type: 'QueueState', queue_id, state: 'sending' });
      void call(() => transport.request({ type: 'SendNow', session_id: id, queue_id }));
    },
    editQueued(queue_id, text) {
      // The core has no edit: the old text leaves the queue and the new one joins its end.
      const id = active();
      if (!id) return;
      void call(async () => {
        await transport.request({ type: 'CancelQueued', session_id: id, queue_id });
        await transport.request({ type: 'SendMessage', session_id: id, text });
      });
    },
    stopSubagent(childId) {
      void call(() => transport.request({ type: 'Stop', session_id: childId }));
    },
    messageSubagent(childId, text) {
      void call(() => transport.request({ type: 'SendMessage', session_id: childId, text }));
    },
    subagentToSession(childId) {
      void call(() => transport.request({ type: 'PromoteSubagent', session_id: childId }));
    },
    loadSession(id) {
      if (!get().sessions[id] && !loading.has(id)) void call(() => load(id));
    },
    continueNow(model) {
      const id = active();
      if (!id) return;
      void call(async () => {
        if (model) await transport.request({ type: 'SetModel', session_id: id, ...model });
        await transport.request({ type: 'ContinueNow', session_id: id });
      });
    },
    cancelWait() {
      const id = active();
      if (id) void call(() => transport.request({ type: 'CancelWait', session_id: id }));
    },
    async createSchedule(schedule) {
      const id = active();
      if (!id) return false;
      return (await call(() => transport.request({ type: 'CreateSchedule', schedule: { ...schedule, session_id: id } }))) !== null;
    },
    async cancelSchedule(schedule_id) {
      return (await call(() => transport.request({ type: 'CancelSchedule', schedule_id }))) !== null;
    },
    async createTask(schedule) {
      const session_id = schedule.session_id || active() || '';
      return (await call(() => transport.request({ type: 'CreateSchedule', schedule: { ...schedule, session_id } }))) !== null;
    },
    async updateSchedule(schedule_id, schedule) {
      return (await call(() => transport.request({ type: 'UpdateSchedule', schedule_id, schedule }))) !== null;
    },
    async pauseSchedule(schedule_id, paused) {
      return (await call(() => transport.request({ type: 'SetSchedulePaused', schedule_id, paused }))) !== null;
    },
    async runScheduleNow(schedule_id) {
      return (await call(() => transport.request({ type: 'RunScheduleNow', schedule_id }))) !== null;
    },
    taskEditor: null,
    openTaskEditor(taskEditor) {
      set({ taskEditor });
    },
    renaming: null,
    startRename(id, where = 'side') {
      set({ renaming: id ? { id, where } : null });
    },
    async renameSession(session_id, title) {
      set({ renaming: null });
      const name = title.trim();
      const before = get().summaries.find((x) => x.id === session_id)?.title;
      if (!name || name === before) return false;
      return (await call(() => transport.request({ type: 'RenameSession', session_id, title: name }))) !== null;
    },
    async loadLimitSettings() {
      const answer = await call(() => transport.request({ type: 'GetLimitSettings' }));
      if (answer) set({ limitSettings: answer.settings });
    },
    setLimitSettings(settings) {
      set({ limitSettings: settings });
      void call(() => transport.request({ type: 'SetLimitSettings', settings }));
    },
    compactNow() {
      const id = active();
      if (!id || get().compacting.includes(id)) return;
      set({ compacting: [...get().compacting, id] });
      void call(() => transport.request({ type: 'CompactSession', session_id: id })).finally(() => set({ compacting: get().compacting.filter((x) => x !== id) }));
    },
    fail(error) {
      set({ toast: error instanceof Error ? error.message : String(error) });
    },
    deleting: null,
    askDelete(id) {
      if (!id) return set({ deleting: null });
      set({ deleting: { id, preview: null } });
      void call(() => transport.request({ type: 'PreviewDeleteSession', session_id: id })).then((answer) => {
        if (get().deleting?.id !== id) return;
        set({ deleting: answer ? { id, preview: answer.preview } : null });
      });
    },
    async deleteSession(id, force) {
      const title = get().summaries.find((s) => s.id === id)?.title ?? '';
      const wasActive = get().activeId === id;
      const answer = await call(() => transport.request({ type: 'DeleteSession', session_id: id, force }));
      set({ deleting: null });
      if (!answer) return;
      drop(familyOf(get().summaries, id));
      const left = answer.undo_until - Date.now();
      offerUndo({ kind: 'deleted', id, title, ms: Math.max(0, left - UNDO_MARGIN_MS), wasActive });
    },
    undo: null,
    async undoLast() {
      const undo = get().undo;
      if (!undo) return;
      clearTimeout(undoTimer);
      set({ undo: null });
      const type = undo.kind === 'deleted' ? 'UndoDeleteSession' : 'UnarchiveSession';
      if ((await call(() => transport.request({ type, session_id: undo.id }))) === null) return;
      if (undo.wasActive) await get().open(undo.id);
    },
    async archiveSession(id) {
      const ids = familyOf(get().summaries, id);
      const title = get().summaries.find((s) => s.id === id)?.title ?? '';
      const wasActive = !!get().activeId && ids.has(get().activeId!);
      if ((await call(() => transport.request({ type: 'ArchiveSession', session_id: id }))) === null) return;
      // Hidden at once; the core's own updates say the same.
      const at = Date.now();
      set((st) => ({ summaries: st.summaries.map((s) => (ids.has(s.id) && !s.archived_at ? { ...s, archived_at: at } : s)) }));
      leave(ids);
      offerUndo({ kind: 'archived', id, title, ms: UNDO_ARCHIVE_MS, wasActive });
    },
    async unarchiveSession(id) {
      await call(() => transport.request({ type: 'UnarchiveSession', session_id: id }));
    },
    archiveOpen: false,
    showArchive(archiveOpen) {
      set({ archiveOpen });
    },
  };
});

export const useActive = <T,>(pick: (s: SessionState) => T): T | undefined =>
  useApp((st) => {
    const s = st.activeId ? st.sessions[st.activeId] : undefined;
    return s ? pick(s) : undefined;
  });

