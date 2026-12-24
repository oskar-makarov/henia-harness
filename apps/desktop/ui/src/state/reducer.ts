import type { MessageOrigin } from '@protocol/MessageOrigin';
import { childReport, type ChildReport } from '../lib/childReport';
import type { HookEvent } from '@protocol/HookEvent';
import type { Handoff } from '@protocol/Handoff';
import type { BudgetNotice } from '@protocol/BudgetNotice';
import type { Review } from '@protocol/Review';
import type { WaitInfo } from '@protocol/WaitInfo';
import type { GateRun } from '@protocol/GateRun';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { lineTotals } from '../lib/evidence';
import type { OwnerQuestion } from '@protocol/OwnerQuestion';
import type { Compaction, Event, Fork, LimitWait, Message, PermissionRequest, PlanItem, SessionInfo, SessionSnapshot, ToolResult, TurnEnd, Usage } from '../protocol/types';
import { t, type Key } from '../i18n';
import type { LocalEvent, QueueState } from './view';
import { describeAgentCall, errorKind, parseDiff, type DiffLine, type ErrorKind, type ToolView } from '../protocol/tools';

export interface ToolCall {
  id: string;
  name: string;
  arguments: string;
  view: ToolView;
  label: string;
  labelKey: Key | null;
  title: string;
  at: number;
  output: string;
  result: ToolResult | null;
  is_error: boolean;
  duration_ms: number;
}

export type Decision = 'allow_once' | 'allow_always' | 'deny' | 'modify' | 'stopped';

export type FeedItem =
  | { type: 'history_placeholder'; id: string; ref: HistoryRef }
  | { type: 'child_report'; id: string; text: string; at: number; report: ChildReport }
  /** `interjected`: sent now, into the running work, rather than after it. */
  | { type: 'user'; id: string; text: string; at: number; interjected?: boolean; scheduled?: boolean }
  | {
      type: 'assistant';
      id: string;
      model: string;
      at: number;
      /** First assistant message after the user spoke: shows the author line. */
      first: boolean;
      reasoning: string;
      text: string;
      streaming: boolean;
      /** Cut short by a message the user sent now. */
      interrupted?: boolean;
    }
  | { type: 'tools'; id: string; calls: ToolCall[] }
  | { type: 'tasks'; id: string; steps: PlanItem[] }
  /** `owner`: the child session that asks, when a subagent asks in its parent's feed. */
  | { type: 'permission'; id: string; request: PermissionRequest; decision: Decision | null; from?: string; owner?: string }
  /** The children a delegate call started. */
  | { type: 'subagents'; id: string; callId: string }
  | {
      type: 'turn';
      id: string;
      at: number;
      reason: TurnEnd;
      usage: Usage;
      /** False when the engine did not report its tokens. */
      usage_known: boolean;
      cost: number | null;
      duration_ms: number;
      tool_calls: number;
      files: number;
      added: number;
      removed: number;
      /** What backs the result, when the turn changed files. Older cores send none. */
      evidence?: TaskEvidence;
      /** The last checks before the turn ended, shown inside its card (`groupFeed`). */
      gate?: GateRun;
    }
  | { type: 'warning'; id: string; agentName: string }
  | { type: 'error'; id: string; kind: ErrorKind; message: string }
  | { type: 'notice'; id: string; count: number }
  /** The older history going to the model was replaced with a summary. */
  | { type: 'compacted'; id: string; at: number; compaction: Compaction }
  /** The session went on on another engine: one quiet line, the package on demand. */
  | { type: 'handoff'; id: string; at: number; handoff: Handoff }
  /** A limit or the budget is near or reached: one quiet line. */
  | { type: 'budget'; id: string; at: number; notice: BudgetNotice }
  /** The review engine's verdict on the last task, collapsed by default. */
  | { type: 'review'; id: string; at: number; review: Review }
  /** A turn paused by a provider or subscription limit, and how the pause ended. */
  | { type: 'pause'; id: string; at: number; wait: LimitWait; end: { at: number; how: 'auto' | 'manual' | 'cancelled' } | null }
  /** A dev server the agent started: opens in the Browser tab while it runs. */
  | { type: 'app'; id: string; at: number; pid: number; url: string; running: boolean }
  /** A `wait_for` call: one quiet live line while it waits, its outcome after. `error`: refused before it started. */
  | { type: 'wait'; id: string; callId: string; at: number; wait: WaitInfo | null; error: string | null }
  /** A hook of the project ran: a quiet line, its output on demand. */
  | { type: 'hook'; id: string; at: number; event: HookEvent; command: string; ok: boolean; blocked: boolean; output: string; timed_out: boolean }
  /** The checks before the turn ended: one quiet line. */
  | { type: 'gate'; id: string; at: number; gate: GateRun };

export interface FileChange {
  path: string;
  created: boolean;
  added: number;
  removed: number;
  lines: DiffLine[];
}

export interface SessionState {
  summary: SessionInfo;
  items: FeedItem[];
  queued: { queue_id: string; text: string; state: QueueState; origin?: MessageOrigin; report?: ChildReport }[];
  /** Queue ids that were delivered or cancelled: a late duplicate must not bring them back. */
  queue_done: string[];
  plan: PlanItem[];
  changes: FileChange[];
  busy: boolean;
  turn_started_at: number;
  turn: { files: string[]; added: number; removed: number; calls: number };
  /** A schedule fired: the next user message is its task. */
  fired: boolean;
  /** Places where the conversation has more than one branch. */
  forks: Fork[];
  /** Questions of the agent still without an answer. */
  questions?: OwnerQuestion[];
  /** What the open app logged that nobody looked at yet, for the badge. */
  appLogs: { errors: number; warnings: number; url: string | null } | null;
  fragmentPending?: Event[];
  fragmentOverflow?: boolean;
  diffApplied?: string[];
}

/** Events made by the UI itself. */
export type { LocalEvent };

const NO_TURN = { files: [], added: 0, removed: 0, calls: 0 };

export function emptySession(summary: SessionInfo): SessionState {
  return { summary, items: [], queued: [], queue_done: [], plan: [], changes: [], busy: false, turn_started_at: 0, turn: NO_TURN, fired: false, forks: [], appLogs: null };
}

/** Closes the pause that is still open, if any. */
function endPause(items: FeedItem[], at: number, how: 'auto' | 'manual' | 'cancelled'): FeedItem[] {
  const i = lastIndex(items, (it) => it.type === 'pause' && it.end === null);
  return i < 0 ? items : replaceAt(items, i, { ...(items[i] as Extract<FeedItem, { type: 'pause' }>), end: { at, how } });
}

function lastIndex(items: FeedItem[], test: (item: FeedItem) => boolean): number {
  for (let i = items.length - 1; i >= 0; i--) if (test(items[i])) return i;
  return -1;
}

function replaceAt(items: FeedItem[], index: number, item: FeedItem): FeedItem[] {
  const next = items.slice();
  next[index] = item;
  return next;
}

/** A message stops streaming as soon as anything else happens in the session. */
function settle(items: FeedItem[]): FeedItem[] {
  const i = lastIndex(items, (it) => it.type === 'assistant' && it.streaming);
  return i < 0 ? items : replaceAt(items, i, { ...items[i], streaming: false } as FeedItem);
}

function findCall(items: FeedItem[], callId: string): number {
  return lastIndex(items, (it) => it.type === 'tools' && it.calls.some((c) => c.id === callId));
}

function updateCall(items: FeedItem[], callId: string, patch: (call: ToolCall) => ToolCall): FeedItem[] {
  const i = findCall(items, callId);
  if (i < 0) return items;
  const group = items[i] as Extract<FeedItem, { type: 'tools' }>;
  return replaceAt(items, i, { ...group, calls: group.calls.map((c) => (c.id === callId ? patch(c) : c)) });
}

/** Closes open permission requests: answered by a result, or left by a finished turn. */
function closePermissions(items: FeedItem[], test: (r: PermissionRequest) => boolean, decision: (r: PermissionRequest) => Decision): FeedItem[] {
  let next = items;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.type === 'permission' && it.decision === null && test(it.request)) next = replaceAt(next, i, { ...it, decision: decision(it.request) });
  }
  return next;
}

function mergeChange(changes: FileChange[], path: string, diff: ReturnType<typeof parseDiff>): FileChange[] {
  const i = changes.findIndex((c) => c.path === path);
  if (i < 0) return [...changes, { path, created: diff.created, added: diff.added, removed: diff.removed, lines: diff.lines }];
  const prev = changes[i];
  const next = changes.slice();
  next[i] = { ...prev, added: prev.added + diff.added, removed: prev.removed + diff.removed, lines: [...prev.lines, ...diff.lines] };
  return next;
}

function active(state: SessionInfo['state']): boolean {
  return ['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance'].includes(state);
}

function startTurn(state: SessionState, at: number): SessionState {
  const summary = active(state.summary.state) ? state.summary : { ...state.summary, state: 'running' as const };
  return state.busy ? { ...state, summary } : { ...state, summary, busy: true, turn_started_at: at, turn: NO_TURN };
}

/**
 * Folds one event into the session. Safe to apply twice: history and live events overlap
 * after (re)connecting, so every event with an id is ignored when that id is already known.
 * `at` is the event time: stored time for history, now for live events.
 */
function appendBytes(current: string, text: string, offset: number): string | null {
  if (!Number.isSafeInteger(offset) || offset < 0) return null;
  const encoder = new TextEncoder(), before = encoder.encode(current), incoming = encoder.encode(text);
  if (offset > before.length) return null;
  const overlap = Math.min(before.length - offset, incoming.length);
  for (let i = 0; i < overlap; i++) if (before[offset + i] !== incoming[i]) return null;
  if (overlap === incoming.length) return current;
  try { return current + new TextDecoder('utf-8', { fatal: true }).decode(incoming.subarray(overlap)); }
  catch { return null; }
}

function pendingFragment(state: SessionState, event: Event): SessionState {
  const pending = state.fragmentPending ?? [];
  if ((event.type === 'TextDelta' || event.type === 'ReasoningDelta') && typeof event.offset === 'number'
      && pending.some(item => JSON.stringify(item) === JSON.stringify(event))) return state;
  const encoder = new TextEncoder();
  const bytes = pending.reduce((total, item) => total + encoder.encode(JSON.stringify(item)).length, 0)
    + encoder.encode(JSON.stringify(event)).length;
  if (pending.length >= 64 || bytes > 262144) return { ...state, fragmentOverflow: true };
  return { ...state, fragmentPending: [...pending, event] };
}

export function reduce(state: SessionState, event: Event | LocalEvent, at: number, messages?: Map<string, Message>): SessionState {
  switch (event.type) {
    case 'SessionUpdated': {
      if (event.session.updated_at < state.summary.updated_at) return state;
      const next = { ...state, summary: event.session };
      if (active(event.session.state)) return startTurn(next, at);
      // Metadata also arrives outside a prompt, without a TurnFinished.
      return { ...next, busy: false, items: settle(state.items) };
    }

    case 'InputDelivered': {
      const m = messages?.get(event.message.id) ?? event.message;
      const report = childReport(m.text, m.origin, !!messages);
      const sentNow = state.queued.some((q) => q.queue_id === event.queue_id && q.state === 'sending');
      // A delivered message stays on the composer for a moment as delivered, see QueueDropped.
      const queued = event.queue_id ? state.queued.map((q) => (q.queue_id === event.queue_id ? { ...q, state: 'delivered' as const } : q)) : state.queued;
      const queue_done = event.queue_id ? [...state.queue_done, event.queue_id] : state.queue_done;
      if (state.items.some((it) => (it.type === 'user' || it.type === 'child_report') && it.id === m.id)) return { ...state, queued, queue_done };
      let items = state.items;
      if (sentNow) {
        // The answer that was streaming when the message went in is marked as cut short.
        const i = lastIndex(items, (it) => it.type === 'assistant' && it.streaming);
        if (i >= 0) items = replaceAt(items, i, { ...items[i], interrupted: true } as FeedItem);
      }
      const user: FeedItem = report ? { type: 'child_report', id: m.id, text: m.text, at, report } : { type: 'user', id: m.id, text: m.text, at, interjected: sentNow || undefined, scheduled: state.fired || undefined };
      return { ...startTurn(state, at), queued, queue_done, fired: false, items: [...settle(items), user] };
    }

    case 'MessageStarted': {
      if (state.items.some((it) => it.type === 'assistant' && it.id === event.message_id)) return state;
      const items = settle(state.items);
      const prev = items[items.length - 1];
      const first = !prev || prev.type === 'user' || prev.type === 'child_report' || prev.type === 'turn' || prev.type === 'error';
      const stored = messages?.get(event.message_id);
      return {
        ...(state.busy || active(state.summary.state) || messages ? startTurn(state, at) : state),
        items: [
          ...items,
          {
            type: 'assistant',
            id: event.message_id,
            model: state.summary.model ?? '',
            at,
            first,
            reasoning: stored?.reasoning ?? '',
            text: stored?.text ?? '',
            streaming: !messages,
          },
        ],
      };
    }

    case 'TextDelta':
    case 'ReasoningDelta': {
      // Snapshot texts already include fragments covered by the replay revision.
      const offset = event.offset;
      if (offset === undefined && messages?.has(event.message_id)) return state;
      const i = lastIndex(state.items, (it) => it.type === 'assistant' && it.id === event.message_id);
      if (i < 0) {
        const stored = messages?.get(event.message_id);
        if (offset !== undefined && stored?.role === 'assistant') {
          return reduce({ ...state, items: [...state.items, { type: 'assistant', id: stored.id,
            at, model: state.summary.model ?? '', first: true, text: stored.text,
            reasoning: stored.reasoning, streaming: false }] }, event, at, messages);
        }
        return offset === undefined ? state : pendingFragment(state, event);
      }
      const msg = state.items[i] as Extract<FeedItem, { type: 'assistant' }>;
      const current = event.type === 'TextDelta' ? msg.text : msg.reasoning;
      const value = offset === undefined ? current + event.text : appendBytes(current, event.text, offset);
      if (value === null) return pendingFragment(state, event);
      const next = event.type === 'TextDelta' ? { ...msg, text: value } : { ...msg, reasoning: value };
      return { ...state, items: replaceAt(state.items, i, next) };
    }

    case 'ToolCallStarted': {
      if (findCall(state.items, event.call_id) >= 0) {
        // The agent named the call before it said what the call is.
        return { ...state, items: updateCall(state.items, event.call_id, (c) => ({ ...c, arguments: event.arguments, ...describeAgentCall(event.name, event.arguments, event.title, event.kind) })) };
      }
      if (state.items.some((it) => it.type === 'subagents' && it.callId === event.call_id)) return state;
      const base = state.busy || active(state.summary.state) || messages ? startTurn(state, at) : state;
      if (event.name === 'wait_for') {
        if (state.items.some((it) => it.type === 'wait' && it.callId === event.call_id)) return state;
        return { ...base, turn: { ...base.turn, calls: base.turn.calls + 1 }, items: [...settle(state.items), { type: 'wait', id: `wait-${event.call_id}`, callId: event.call_id, at, wait: null, error: null }] };
      }
      if (event.name === 'delegate') {
        return { ...base, turn: { ...base.turn, calls: base.turn.calls + 1 }, items: [...settle(state.items), { type: 'subagents', id: `subs-${event.call_id}`, callId: event.call_id }] };
      }
      let items = settle(state.items);
      const call: ToolCall = {
        id: event.call_id,
        name: event.name,
        arguments: event.arguments,
        ...describeAgentCall(event.name, event.arguments, event.title, event.kind),
        at,
        output: '',
        result: null,
        is_error: false,
        duration_ms: 0,
      };
      const turn = { ...base.turn, calls: base.turn.calls + 1 };
      // A step whose message carried only tool calls leaves an empty message between two
      // lists: drop it, so the calls of consecutive steps stay one list.
      const empty = items[items.length - 1];
      if (empty?.type === 'assistant' && !empty.text && !empty.reasoning && !empty.first && items[items.length - 2]?.type === 'tools') items = items.slice(0, -1);
      const last = items[items.length - 1];
      // Adjacent calls are glued into one list.
      if (last && last.type === 'tools') return { ...base, turn, items: replaceAt(items, items.length - 1, { ...last, calls: [...last.calls, call] }) };
      return { ...base, turn, items: [...items, { type: 'tools', id: `tools-${event.call_id}`, calls: [call] }] };
    }

    case 'ToolCallOutput': {
      const i = findCall(state.items, event.call_id);
      const group = i < 0 ? null : state.items[i] as Extract<FeedItem, { type: 'tools' }>;
      const open = group?.calls.some((c) => c.id === event.call_id && !c.result);
      const live = !messages && state.turn_started_at > 0 && open && i > lastIndex(state.items, (it) => it.type === 'turn');
      const base = live ? { ...startTurn(state, state.turn_started_at), turn: state.turn } : state;
      return { ...base, items: updateCall(state.items, event.call_id, (c) => (c.result ? c : { ...c, output: c.output + event.chunk })) };
    }

    case 'ToolCallFinished': {
      const w = state.items.findIndex((it) => it.type === 'wait' && it.callId === event.call_id);
      if (w >= 0) {
        const item = state.items[w] as Extract<FeedItem, { type: 'wait' }>;
        const r = event.result;
        // Refused before it began (a path outside the project, a question denied): no wait came.
        if (item.wait || !event.is_error) return { ...state, items: closePermissions(state.items, (q) => q.call_id === event.call_id, () => 'allow_once') };
        const text = r.kind === 'text' ? r.text : '';
        const items = closePermissions(state.items, (q) => q.call_id === event.call_id, () => (text.includes('did not allow') ? 'deny' : 'allow_once'));
        return { ...state, items: replaceAt(items, w, { ...item, error: text }) };
      }
      const i = findCall(state.items, event.call_id);
      const known = i >= 0 && (state.items[i] as Extract<FeedItem, { type: 'tools' }>).calls.find((c) => c.id === event.call_id)?.result;
      const r = known || event.result;
      const text = r.kind === 'diff' ? r.diff : r.kind === 'file' && r.action !== 'read' ? r.diff : null;
      if ((known && text === null) || state.diffApplied?.includes(event.call_id)) return state;
      let items = updateCall(state.items, event.call_id, (c) => c.result ? c : ({ ...c, result: event.result, is_error: event.is_error, duration_ms: Math.max(0, at - c.at) }));
      const refused = event.is_error && event.result.kind === 'text' && event.result.text.includes('did not allow');
      const stopped = event.is_error && event.result.kind === 'text' && event.result.text === 'Stopped by the user.';
      items = closePermissions(items, (r) => r.call_id === event.call_id, () => (stopped ? 'stopped' : refused ? 'deny' : 'allow_once'));
      if (text === null || (r.kind !== 'diff' && r.kind !== 'file')) return { ...state, items };
      const { path } = r;
      const diff = parseDiff(text);
      const t = state.turn;
      return {
        ...state,
        items,
        changes: mergeChange(state.changes, path, diff),
        diffApplied: [...(state.diffApplied ?? []), event.call_id],
        turn: { ...t, files: t.files.includes(path) ? t.files : [...t.files, path], added: t.added + diff.added, removed: t.removed + diff.removed },
      };
    }

    case 'PermissionRequested': {
      if (state.items.some((it) => it.type === 'permission' && it.id === event.request.request_id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'permission', id: event.request.request_id, request: event.request, decision: null }] };
    }

    case 'QuestionAsked':
      return { ...state, questions: [...(state.questions ?? []).filter((q) => q.id !== event.question.id), event.question] };

    case 'QuestionClosed':
      return { ...state, questions: (state.questions ?? []).filter((q) => q.id !== event.question_id) };

    case 'PermissionAnswered':
      return { ...state, items: closePermissions(state.items, (r) => r.request_id === event.request_id, () => event.decision) };

    case 'PlanUpdated': {
      const items = settle(state.items);
      const lastUser = lastIndex(items, (it) => it.type === 'user');
      const i = lastIndex(items, (it) => it.type === 'tasks');
      // One task list per turn: later updates refresh it in place.
      if (i > lastUser) return { ...state, plan: event.plan, items: replaceAt(items, i, { ...items[i], steps: event.plan } as FeedItem) };
      return { ...state, plan: event.plan, items: [...items, { type: 'tasks', id: `tasks-${items.length}`, steps: event.plan }] };
    }

    case 'InputQueued':
      if (state.queue_done.includes(event.queue_id) || state.queued.some((q) => q.queue_id === event.queue_id)) return state;
      return { ...state, queued: [...state.queued, { queue_id: event.queue_id, text: event.text, origin: event.origin, state: 'queued' }] };

    case 'QueueState':
      return { ...state, queued: state.queued.map((q) => (q.queue_id === event.queue_id && q.state !== 'delivered' ? { ...q, state: event.state } : q)) };

    case 'EvidenceRead': {
      const read = new Map(event.evidence.map((e) => [e.id, e]));
      let changed = false;
      const items = state.items.map((it) => {
        const now = it.type === 'turn' && it.evidence ? read.get(it.evidence.id) : undefined;
        if (it.type !== 'turn' || !it.evidence || !now || (now.changed_since === it.evidence.changed_since && JSON.stringify(now.reviews ?? []) === JSON.stringify(it.evidence.reviews ?? []))) return it;
        changed = true;
        return { ...it, evidence: { ...it.evidence, changed_since: now.changed_since, reviews: now.reviews } };
      });
      return changed ? { ...state, items } : state;
    }

    case 'QueueDropped':
      return { ...state, queued: state.queued.filter((q) => q.queue_id !== event.queue_id) };

    case 'ChildPermission': {
      if (state.items.some((it) => it.type === 'permission' && it.id === event.request.request_id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'permission', id: event.request.request_id, request: event.request, decision: null, from: event.from, owner: event.owner }] };
    }

    case 'InputCancelled':
      return { ...state, queued: state.queued.filter((q) => q.queue_id !== event.queue_id), queue_done: [...state.queue_done, event.queue_id] };

    // Never sent: the turn waited for a connection and the wait was cancelled.
    case 'InputWithdrawn':
      return { ...state, items: state.items.filter((i) => !((i.type === 'user' || i.type === 'child_report') && i.id === event.message_id)) };

    case 'ContextTrimmed': {
      const count = event.trimmed_results;
      const last = state.items[state.items.length - 1];
      if (last?.type === 'notice' && last.count === count) return state;
      return { ...state, items: [...settle(state.items), { type: 'notice', id: `notice-${state.items.length}`, count }] };
    }

    case 'LocalApp': {
      const id = `app-${event.pid}-${event.url}`;
      const i = state.items.findIndex((it) => it.id === id);
      if (i >= 0) {
        const app = state.items[i] as Extract<FeedItem, { type: 'app' }>;
        return app.running && !event.running ? { ...state, items: replaceAt(state.items, i, { ...app, running: false }) } : state;
      }
      // A stop with no card: nothing to show.
      if (!event.running) return state;
      return { ...state, items: [...state.items, { type: 'app', id, at, pid: event.pid, url: event.url, running: true }] };
    }

    case 'HookRan': {
      const id = `hook-${event.id || `${at}-${event.command}`}`;
      if (state.items.some((it) => it.id === id)) return state;
      const item: FeedItem = { type: 'hook', id, at, event: event.event, command: event.command, ok: event.exit_code === 0 && !event.timed_out, blocked: event.blocked, output: event.output, timed_out: event.timed_out };
      return { ...state, items: [...settle(state.items), item] };
    }

    case 'GateRan': {
      const id = `gate-${event.gate.id}`;
      if (state.items.some((it) => it.id === id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'gate', id, at, gate: event.gate }] };
    }

    case 'AppLogsUpdated':
      return { ...state, appLogs: event.errors || event.warnings ? { errors: event.errors, warnings: event.warnings, url: event.url } : null };

    case 'WaitUpdated': {
      const w = state.items.findIndex((it) => it.type === 'wait' && it.callId === event.wait.call_id);
      if (w < 0) return { ...state, items: [...state.items, { type: 'wait', id: `wait-${event.wait.call_id}`, callId: event.wait.call_id, at: event.wait.started_at, wait: event.wait, error: null }] };
      const item = state.items[w] as Extract<FeedItem, { type: 'wait' }>;
      // A late copy of the waiting state must not bring back a finished line.
      if (item.wait && item.wait.state !== 'waiting' && event.wait.state === 'waiting') return state;
      return { ...state, items: replaceAt(state.items, w, { ...item, wait: event.wait }) };
    }

    case 'EngineHandoff': {
      const id = `handoff-${event.handoff.at}`;
      if (state.items.some((it) => it.id === id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'handoff', id, at, handoff: event.handoff }] };
    }

    case 'BudgetNotice': {
      const id = `budget-${event.notice.id}`;
      if (state.items.some((it) => it.id === id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'budget', id, at, notice: event.notice }] };
    }

    case 'ReviewReady': {
      const id = `review-${event.review.session_id}`;
      if (state.items.some((it) => it.id === id)) return state;
      // On the card of the change it is about; the line below is for a turn not loaded.
      const { evidence_id } = event.review;
      const i = lastIndex(state.items, (it) => it.type === 'turn' && !!evidence_id && it.evidence?.id === evidence_id);
      if (i >= 0) {
        const turn = state.items[i] as Extract<FeedItem, { type: 'turn' }>;
        const others = (turn.evidence!.reviews ?? []).filter((r) => r.session_id !== event.review.session_id);
        const review = messages ? event.review : { ...event.review, changed_since: !!event.review.changed_during };
        return { ...state, items: replaceAt(state.items, i, { ...turn, evidence: { ...turn.evidence!, reviews: [review, ...others] } }) };
      }
      return { ...state, items: [...state.items, { type: 'review', id, at, review: event.review }] };
    }

    case 'HistoryCompacted': {
      if (state.items.some((it) => it.type === 'compacted' && it.id === event.compaction.id)) return state;
      return { ...state, items: [...settle(state.items), { type: 'compacted', id: event.compaction.id, at, compaction: event.compaction }] };
    }

    case 'TurnFinished': {
      // A turn ends once: a second copy arrives only from overlapping history.
      if ((!state.busy && !state.turn_started_at) || state.items.some((it) => it.type === 'turn' && it.at === at)) return state;
      const items = endPause(closePermissions(settle(state.items), () => true, () => 'stopped'), at, 'cancelled');
      const t = state.turn;
      // From history the record is as old as the turn: whether it holds is not known yet.
      const evidence = event.evidence && messages ? { ...event.evidence, changed_since: null } : event.evidence;
      const lines = evidence ? lineTotals(evidence) : t;
      return {
        ...state,
        busy: false,
        summary: { ...state.summary, state: event.reason === 'finished' ? 'done' : event.reason === 'stopped' ? 'idle' : 'error' },
        turn_started_at: 0,
        turn: NO_TURN,
        items: [
          ...items,
          {
            type: 'turn',
            id: `turn-${items.length}`,
            at,
            reason: event.reason,
            usage: event.usage,
            usage_known: event.usage_known !== false,
            cost: event.cost,
            duration_ms: Math.max(0, at - state.turn_started_at),
            tool_calls: t.calls,
            files: evidence ? evidence.files_total : t.files.length,
            added: lines.added,
            removed: lines.removed,
            ...(evidence && { evidence }),
          },
        ],
      };
    }

    case 'TurnPaused': {
      // Another retry of the same pause updates its block instead of adding one.
      const i = lastIndex(state.items, (it) => it.type === 'pause' && it.end === null);
      if (i >= 0) return { ...state, items: replaceAt(state.items, i, { ...(state.items[i] as Extract<FeedItem, { type: 'pause' }>), wait: event.wait }) };
      const items = settle(state.items);
      return { ...state, items: [...items, { type: 'pause', id: `pause-${items.length}`, at, wait: event.wait, end: null }] };
    }

    case 'TurnResumed':
      return { ...state, items: endPause(state.items, at, event.manual ? 'manual' : 'auto') };

    case 'ScheduleFired':
      return { ...state, fired: true };

    case 'InputSentNow':
      return { ...state, queued: state.queued.map((q) => (q.queue_id === event.queue_id && q.state === 'queued' ? { ...q, state: 'sending' as const } : q)) };

    case 'UsageRecorded':
    case 'LimitsUpdated':
    case 'UsageSummaryUpdated':
    case 'ScheduleUpdated':
    case 'ScheduleRemoved':
    case 'TaskNotice':
    case 'McpServerUpdated':
    case 'MemoryUpdated':
    case 'RemoteUpdated':
    case 'RemoteDeviceConnected':
    case 'AttemptsUpdated':
    case 'WorkspacesChanged':
    case 'HistoryChanged':
    case 'CompareUpdated':
    case 'AgentSignInUpdated':
    case 'MergeUpdated':
    case 'AutoDecided':
    case 'BrowserFrame':
    case 'BrowserUpdated':
    case 'SpaceCoreMessage':
    case 'SpaceCoreClosed':
    case 'SpaceRuntimeUpdateChanged':
    case 'SpaceFrame':
    case 'SpaceTerminalData':
    case 'SpaceTerminalClosed':
    case 'HardwareUpdated':
    case 'SerialData':
    case 'MqttData':
    case 'BoardUpdated':
      return state;

    case 'ConversationReset': {
      if (state.items.some((item) => item.type === 'warning' && item.id === event.id)) return state;
      return { ...state, items: [...state.items, { type: 'warning', id: event.id, agentName: event.agent_name }] };
    }

    case 'Error': {
      const legacyReset = /^(.+) could not restore its earlier conversation and starts a new one\.$/.exec(event.message);
      if (legacyReset) {
        const id = `legacy-reset-${at}-${legacyReset[1]}`;
        if (state.items.some((item) => item.type === 'warning' && item.id === id)) return state;
        return { ...state, items: [...state.items, { type: 'warning', id, agentName: legacyReset[1] }] };
      }
      // Errors end a turn: one after the turn ended is a copy from overlapping history.
      const last = state.items[state.items.length - 1];
      if (!state.busy || (last?.type === 'error' && last.message === event.message)) return state;
      const items = settle(state.items);
      return { ...state, items: [...items, { type: 'error', id: `error-${items.length}`, kind: errorKind(event.message), message: event.message }] };
    }

    // An event of a newer core: the session stays as it is.
    default:
      return state;
  }
}

/** The whole session from a snapshot: stored history replayed, texts taken from the messages. */
import type { ContentRef as HistoryRef } from '@protocol/ContentRef';
export type { HistoryRef };
export type { SessionPage as HistoryPage } from '@protocol/SessionPage';
import type { HistoryEntry as PageEntry } from '@protocol/HistoryEntry';
import type { HistorySeed } from '@protocol/HistorySeed';

export function fromPage(snapshot: SessionSnapshot, entries: PageEntry[], buffered: Event[], checkpoints: HistorySeed[] = [], messageOrder: string[] = [], deferred: HistoryRef[] = []): SessionState {
  const ordered = [...new Map(entries.map(entry => [entry.index, entry])).values()]
    .sort((a, b) => BigInt(a.index) < BigInt(b.index) ? -1 : BigInt(a.index) > BigInt(b.index) ? 1 : 0);
  return fromSnapshot({ ...snapshot, history: ordered.flatMap(entry => entry.event ? [{ at: entry.at, event: entry.event }] : []) }, buffered, true,
    { entries: ordered, checkpoints, messageOrder, deferred });
}

export function fromSnapshot(snapshot: SessionSnapshot, buffered: Event[] = [], seedStreaming = false,
  seeds?: { entries: PageEntry[]; checkpoints: HistorySeed[]; messageOrder: string[]; deferred: HistoryRef[] }): SessionState {
  const replay = (current: SessionState, event: Event, at: number, known?: Map<string, Message>) => {
    if (seedStreaming && (event.type === 'TextDelta' || event.type === 'ReasoningDelta')
        && event.offset == null && messages.has(event.message_id)) {
      // Vault transformations intentionally omit byte coordinates. Snapshot overlap is unknowable.
      return pendingFragment(current, event);
    }
    if (seedStreaming && event.type === 'ToolCallOutput') {
      const index = findCall(current.items, event.call_id);
      const item = index < 0 ? null : current.items[index];
      const completed = item?.type === 'tools' && item.calls.some(call => call.id === event.call_id && call.result);
      if (index < 0) return pendingFragment(current, event);
      if (completed) return current;
    }
    return reduce(current, event, at, known);
  };
  const messages = new Map(snapshot.messages.map((m) => [m.id, m]));
  if (snapshot.streaming) messages.set(snapshot.streaming.id, snapshot.streaming);
  // Historical metadata must be compared with other history, not the final revision.
  let state = emptySession({ ...snapshot.info, state: 'idle', updated_at: 0 });
  const seed = (id: string, at: number) => {
    const message = messages.get(id);
    const existing = state.items.some(item => item.id === id);
    if (existing && message?.role !== 'assistant') return;
    if (!message) {
      const ref = seeds?.deferred.find(item => item.message_id === id);
      if (ref) state = { ...state, items: [...state.items, { type: 'history_placeholder', id, ref }] };
      return;
    }
    if (message.role === 'user') {
      const report = childReport(message.text, message.origin, true);
      state = { ...state, items: [...state.items, report ? { type: 'child_report', id, at, text: message.text, report }
        : { type: 'user', id, at, text: message.text }] };
    } else if (message.role === 'assistant') {
      if (!existing) state = { ...state, items: [...state.items, { type: 'assistant', id, at, first: true,
        model: snapshot.info.model ?? '', text: message.text, reasoning: message.reasoning,
        streaming: snapshot.streaming?.id === id }] };
      const calls = message.tool_calls.filter(call => findCall(state.items, call.id) < 0).map(call => ({
        id: call.id, name: call.name, arguments: call.arguments, ...describeAgentCall(call.name, call.arguments, null, null),
        at, output: '', result: null, is_error: false, duration_ms: 0,
      }));
      if (calls.length) state = { ...state, items: [...state.items, { type: 'tools', id: `seed-tools-${id}`, calls }] };
    } else if (message.tool_call_id) {
      if (findCall(state.items, message.tool_call_id) < 0) {
        state = { ...state, items: [...state.items, { type: 'tools', id: `seed-result-${id}`, calls: [{
          id: message.tool_call_id, name: '', arguments: '', ...describeAgentCall('', '', null, null),
          title: t('feed.historyPartial'), at, output: '', result: message.tool_result ?? { kind: 'text', text: message.text },
          is_error: message.is_error, duration_ms: 0,
        }] }] };
      }
      state = { ...state, items: updateCall(state.items, message.tool_call_id, call => call.result ? call
        : { ...call, result: message.tool_result ?? { kind: 'text', text: message.text }, is_error: message.is_error }) };
    }
  };
  if (seeds) {
    const order = new Map(seeds.messageOrder.map((id, index) => [id, index]));
    const checkpoints = [...seeds.checkpoints].sort((a, b) => (order.get(a.message_id) ?? 0) - (order.get(b.message_id) ?? 0));
    const seedOrdered = (id: string) => {
      const existing = new Set(state.items.map(item => item.id));
      seed(id, 0);
      const added = state.items.filter(item => !existing.has(item.id));
      if (!added.length) return;
      const items = state.items.filter(item => existing.has(item.id));
      const rank = order.get(id) ?? Number.MAX_SAFE_INTEGER;
      const next = items.findIndex(item => order.has(item.id) && order.get(item.id)! > rank);
      items.splice(next < 0 ? items.length : next, 0, ...added);
      state = { ...state, items };
    };
    for (const entry of seeds.entries) {
      for (const checkpoint of checkpoints) if (checkpoint.before_index === entry.index) seed(checkpoint.message_id, entry.at);
      if (entry.event) state = reduce(state, entry.event, entry.at, messages);
    }
    for (const checkpoint of checkpoints) if (checkpoint.before_index === null) seedOrdered(checkpoint.message_id);
    // Selected stored messages without an event still render, in server message_order.
    for (const id of seeds.messageOrder) seedOrdered(id);
  } else for (const { at, event } of snapshot.history) state = reduce(state, event, at, messages);
  // A buffered summary is a core revision barrier. Everything before it happened
  // before the live snapshot when its revision is already covered by snapshot.info.
  const covered = buffered.findLastIndex((e) => e.type === 'SessionUpdated' && e.session.updated_at <= snapshot.info.updated_at);
  if (covered >= 0) {
    const stored = new Set(snapshot.history.map(({ event }) => JSON.stringify(event)));
    for (const event of buffered.slice(0, covered + 1)) {
      if (!stored.has(JSON.stringify(event))) state = replay(state, event, snapshot.info.updated_at, messages);
    }
  }
  state = { ...state, forks: snapshot.forks ?? [], questions: snapshot.questions ?? [], summary: seedStreaming && state.summary.updated_at > snapshot.info.updated_at ? state.summary : snapshot.info, plan: snapshot.plan, queued: snapshot.queued.map((q) => ({ queue_id: q.queue_id, text: q.text, origin: q.origin, report: childReport(q.text, q.origin, true) ?? undefined, state: 'queued' as const })) };
  // The live request wins over a missing or already settled event in stored history.
  if (snapshot.pending_permission) {
    const request = snapshot.pending_permission;
    const i = state.items.findIndex((it) => it.type === 'permission' && it.id === request.request_id);
    const item: Extract<FeedItem, { type: 'permission' }> = { type: 'permission', id: request.request_id, request, decision: null };
    state = { ...state, items: i < 0 ? [...state.items, item] : replaceAt(state.items, i, item) };
  }
  // The message being streamed now keeps its caret.
  if (snapshot.streaming) {
    const i = lastIndex(state.items, (it) => it.type === 'assistant' && it.id === snapshot.streaming!.id);
    if (i >= 0) state = { ...state, items: replaceAt(state.items, i, { ...state.items[i], streaming: true } as FeedItem) };
    else if (seedStreaming) {
      const message = snapshot.streaming;
      state = { ...state, items: [...state.items, { type: 'assistant', id: message.id,
        model: snapshot.info.model ?? '', at: snapshot.info.updated_at, first: true,
        text: message.text, reasoning: message.reasoning, streaming: true }] };
    }
  }
  const running = active(snapshot.info.state);
  if (running && !state.busy) state = { ...state, busy: true, turn_started_at: snapshot.info.updated_at, turn: NO_TURN };
  // A turn cut short by a restart of the core has no TurnFinished: close what it left open.
  if (!running) state = { ...state, busy: false, turn_started_at: 0, turn: NO_TURN, items: closePermissions(settle(state.items), () => true, () => 'stopped') };
  for (const event of buffered.slice(covered + 1)) state = replay(state, event, Date.now());
  // A snapshot may cut before MessageStarted. Retry retained offset fragments after seeding its live row.
  const pending = state.fragmentPending ?? [];
  state = { ...state, fragmentPending: [] };
  for (const event of pending) state = replay(state, event, Date.now());
  return state;
}
