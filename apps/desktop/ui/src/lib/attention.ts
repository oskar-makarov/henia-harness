// What waits for the user, from every session and project at once: the one list behind the
// counter, the queue, the "Needs you" rows and the tray. The core says what each session
// waits for; nothing here is kept.
import type { PermissionRequest, SessionInfo } from '../protocol/types';

/** `failed`: checks of the finished turn failed. `error`: the turn itself did. */
export type AttentionKind = 'permission' | 'question' | 'balance' | 'later' | 'failed' | 'error' | 'done';

export interface AttentionItem {
  id: string;
  kind: AttentionKind;
  /** The agent stands still until the user acts. */
  blocking: boolean;
  /** The session to open. */
  sessionId: string;
  /** The session that asks: a subagent of `sessionId`, or the same. */
  asker: string;
  title: string;
  /** The subagent's name, when it asks. */
  from: string | null;
  project: string;
  at: number;
}

const ORDER: Record<AttentionKind, number> = { permission: 0, question: 0, balance: 1, later: 2, failed: 3, error: 3, done: 4 };

const gone = (s: SessionInfo) => !!s.archived_at || !!s.deleted_at;

/** The list, what blocks first: the longest waiting on top there, the newest result below. */
export function attention(summaries: SessionInfo[]): AttentionItem[] {
  const byId = new Map(summaries.map((s) => [s.id, s]));
  const out: AttentionItem[] = [];
  for (const s of summaries) {
    if (gone(s)) continue;
    // A subagent has no row: it asks in the feed of the session that started it.
    let home: SessionInfo | undefined = s;
    for (const seen = new Set<string>(); home?.kind === 'subagent' && home.parent_id && !seen.has(home.id); ) {
      seen.add(home.id);
      home = byId.get(home.parent_id);
    }
    if (!home || gone(home)) continue;
    const sub = home.id !== s.id;
    const add = (kind: AttentionKind, blocking: boolean, at: number) =>
      out.push({ id: `${kind}:${s.id}`, kind, blocking, sessionId: home.id, asker: s.id, title: home.title, from: sub ? s.title : null, project: home.project_path, at });
    if (s.state === 'waiting_for_user') add(s.open_questions ? 'question' : 'permission', true, s.updated_at);
    else if (s.state === 'needs_balance') add('balance', true, s.updated_at);
    else if (s.open_questions) add('later', false, s.updated_at);
    else if (s.unseen && !sub && s.state !== 'running' && s.state !== 'waiting_for_limit') add(s.state === 'error' ? 'error' : s.unseen.outcome === 'failed' ? 'failed' : 'done', false, s.unseen.at);
  }
  return out.sort((a, b) => ORDER[a.kind] - ORDER[b.kind] || (ORDER[a.kind] < 3 ? a.at - b.at : b.at - a.at));
}

/** Needs an answer, now or later; the rest only waits to be looked at. */
export const asks = (item: Pick<AttentionItem, 'kind'>) => ORDER[item.kind] < 3;

export const isResult = (item: Pick<AttentionItem, 'kind'>) => !asks(item);

/** Kinds of permission the queue may allow. A kind added later is decided in the session. */
const SIMPLE = new Set<PermissionRequest['kind']>(['command', 'edit', 'read_outside', 'tool', 'site', 'internet']);

/**
 * Whether a request can be allowed outside its session. Deletions, secrets, hardware, a wider
 * scope or budget, and anything not shown in full are decided where the work is in view.
 * `args`: the arguments of a connector's call.
 */
export function simplePermission(r: PermissionRequest, args: string | undefined): boolean {
  if (!SIMPLE.has(r.kind) || r.removal || r.paths_incomplete || r.tool === 'merge_queue') return false;
  if (r.kind === 'tool') return args !== undefined;
  if (r.kind === 'edit' || r.kind === 'read_outside') return !!r.path || !!r.paths?.length;
  return !!r.command;
}

/** Requests answered in this window: until the call ends, the stored history shows them as open. */
export const answeredRequests = new Set<string>();

/** Cards take no click this long after anything in the queue moved: a double click never lands on the next request. */
export const SETTLE_MS = 700;

/** Whether Enter allows the request in the feed: nothing else has the keyboard and the queue does not lie over it. */
export const enterAllows = (key: string, busy: { typing: boolean; onControl: boolean; queueOpen: boolean }) => key === 'Enter' && !busy.typing && !busy.onControl && !busy.queueOpen;

/** One line of an Office space's own list, as its page tells the shell. */
export interface SpaceItem {
  sessionId: string;
  kind: AttentionKind;
  title: string;
  project: string;
  at: number;
}

const MAX_SPACE_ITEMS = 50;
const text = (value: unknown, max: number) => (typeof value === 'string' ? value.slice(0, max) : '');

/** The message of a space's page, taken apart: only known kinds, short plain texts, no more than fit. */
export function spaceItems(value: unknown): SpaceItem[] {
  if (!Array.isArray(value)) return [];
  return value.slice(0, MAX_SPACE_ITEMS).flatMap((raw: unknown) => {
    const v = (raw ?? {}) as Record<string, unknown>;
    if (typeof v.kind !== 'string' || !Object.hasOwn(ORDER, v.kind) || typeof v.sessionId !== 'string' || !/^[\w-]{1,64}$/.test(v.sessionId)) return [];
    return [{ sessionId: v.sessionId, kind: v.kind as AttentionKind, title: text(v.title, 200), project: text(v.project, 400), at: typeof v.at === 'number' && Number.isFinite(v.at) ? v.at : 0 }];
  });
}
