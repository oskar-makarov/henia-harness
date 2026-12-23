// The queue of what waits for the user: whether it is open, and the questions and requests
// of sessions that are not on screen, read when the queue shows them.
import { create } from 'zustand';
import type { OwnerQuestion } from '@protocol/OwnerQuestion';
import type { SpaceItem } from '../lib/attention';
import type { SessionInfo } from '../protocol/types';
import { onSpaceHost, spaceClient, tellSpaceHost } from '../lib/spaceClient';
import { transport } from '../transport';
import { answeredRequests, attention } from '../lib/attention';
import { fromPage, type FeedItem, type SessionState } from './reducer';
import { useApp } from './store';

export type AskItem = Extract<FeedItem, { type: 'permission' }>;

export interface Asking {
  /** The revision of the session this was read at. */
  at: number;
  permissions: { item: AskItem; args: string | undefined }[];
  questions: OwnerQuestion[];
  /** It could not be read in full: answered in the session. */
  partial: boolean;
}

interface AttentionState {
  open: boolean;
  setOpen(open: boolean): void;
  asking: Record<string, Asking>;
  /** The session the user looks at now: its result is no news. */
  looking: string | null;
  read(asker: SessionInfo, again?: boolean): Promise<void>;
  /** What each Office space that was opened in this window waits for. */
  spaces: Record<string, SpaceItem[]>;
  /** Tells the core that the result of the session's last turn was seen. */
  seen(session: SessionInfo): Promise<void>;
}

/** What a loaded session still asks, with the arguments a request is about. */
export function pending(state: SessionState): Pick<Asking, 'permissions' | 'questions'> {
  const calls = new Map(state.items.flatMap((it) => (it.type === 'tools' ? it.calls.map((c) => [c.id, c.arguments] as const) : [])));
  // A running command that was allowed looks open in the history: only a session that waits asks.
  const waits = state.summary.state === 'waiting_for_user';
  return {
    permissions: state.items.flatMap((it) => (waits && it.type === 'permission' && it.decision === null && !it.owner && !answeredRequests.has(it.id) ? [{ item: it, args: it.request.kind === 'tool' ? calls.get(it.request.call_id) : undefined }] : [])),
    questions: state.questions ?? [],
  };
}

const reading = new Map<string, number>();

export const useAttention = create<AttentionState>((set, get) => ({
  open: false,
  setOpen: (open) => set(open ? { open } : { open, asking: {} }),
  asking: {},
  looking: null,
  async read(asker, again) {
    const id = asker.id;
    const at = asker.updated_at;
    if (!again && (get().asking[id]?.at === at || reading.get(id) === at)) return;
    reading.set(id, at);
    let found: Asking = { at, permissions: [], questions: [], partial: true };
    try {
      const { page } = await transport.request({ type: 'GetSessionPage', session_id: id, cursor: null }, { timeoutMs: 30_000 });
      if (page && !page.snapshot_ref) {
        found = { at, partial: false, ...pending(fromPage(page.session, page.entries, [], page.checkpoints, page.message_order, page.deferred_messages)) };
      }
    } catch {
      // The row stays and leads to the session.
    }
    // A later read is on its way or done: this answer is of an older state.
    if (reading.get(id) !== at) return;
    reading.delete(id);
    if (get().open) set((s) => ({ asking: { ...s.asking, [id]: found } }));
  },
  spaces: {},
  async seen(session) {
    if (!session.unseen) return;
    try {
      await transport.request({ type: 'GetQuality', project_path: session.project_path, session_id: session.id, seen: session.unseen.at });
    } catch {
      // It stays in the queue until the next look.
    }
  },
}));

const visible = () => document.visibilityState === 'visible' && document.hasFocus() && innerWidth > 0;

/**
 * The session on screen counts as seen, while the user is at this window. `hidden`: something
 * of the shell covers the sessions, such as an Office space; `also` tells when that changes.
 */
export function watchSeen(hidden: () => boolean, also: (look: () => void) => () => void): () => void {
  const asked = new Set<string>();
  const look = () => {
    const { activeId, summaries, view, sessions } = useApp.getState();
    const session = view === 'session' && activeId && sessions[activeId] ? summaries.find((s) => s.id === activeId) : undefined;
    const looking = session && !hidden() && visible() ? session.id : null;
    if (useAttention.getState().looking !== looking) useAttention.setState({ looking });
    if (!looking || !session?.unseen) return;
    const key = `${session.id}:${session.unseen.at}`;
    if (asked.has(key)) return;
    asked.add(key);
    void useAttention.getState().seen(session).finally(() => asked.delete(key));
  };
  const stop = useApp.subscribe((now, before) => {
    if (now.summaries !== before.summaries || now.activeId !== before.activeId || now.view !== before.view || now.mobileList !== before.mobileList || now.sessions !== before.sessions) look();
  });
  const stopAlso = also(look);
  window.addEventListener('focus', look);
  window.addEventListener('blur', look);
  document.addEventListener('visibilitychange', look);
  look();
  return () => {
    stop();
    stopAlso();
    window.removeEventListener('focus', look);
    window.removeEventListener('blur', look);
    document.removeEventListener('visibilitychange', look);
  };
}

/** The page of an Office space tells the shell what waits there. */
export function tellAttention(): () => void {
  if (!spaceClient) return () => undefined;
  let last = '';
  const tell = () => {
    const items = attention(useApp.getState().summaries).slice(0, 50).map(({ sessionId, kind, title, project, at }) => ({ sessionId, kind, title, project, at }));
    const text = JSON.stringify(items);
    if (text === last) return;
    last = text;
    tellSpaceHost('attention', { items });
  };
  tell();
  const stop = useApp.subscribe((now, before) => { if (now.summaries !== before.summaries) tell(); });
  const unlisten = onSpaceHost('session', (data) => {
    const id = data.session_id;
    if (typeof id === 'string' && useApp.getState().summaries.some((s) => s.id === id)) void useApp.getState().open(id);
  });
  return () => { stop(); unlisten(); };
}

/** The shell asks the page of a space to open one of its sessions. */
export const SPACE_SESSION_EVENT = 'henia-space-session';
export function openSpaceSession(id: string, sessionId: string) {
  dispatchEvent(new CustomEvent(SPACE_SESSION_EVENT, { detail: { id, sessionId } }));
}
