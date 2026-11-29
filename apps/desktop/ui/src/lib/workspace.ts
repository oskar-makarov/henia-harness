// The workspace as it was left: the open session, the right panel (open or not, its tab
// and width), where each conversation was scrolled to, and text typed but not sent. Kept
// in the window's own storage, which in portable mode lives in the data folder next to
// the app. One record per window; Settings, General can turn it off.

const ENABLED_KEY = 'henia.restore';
const KEY = 'henia.workspace.main';
/** Drafts and scroll positions of this many sessions at most, the latest kept. */
const KEEP = 50;

export interface Workspace {
  activeId: string | null;
  panelOpen: boolean | null;
  panelTab: string | null;
  /** In pixels; null keeps the default. */
  panelWidth: number | null;
  /** Unsent text by session. */
  drafts: Record<string, string>;
  attachments: Record<string, { key: string; name: string; path: string }[]>;
  collapsedChildren: Record<string, boolean>;
  collapsedPlatformSessions: Record<string, boolean>;
  /** Scroll offset from the bottom by session; absent or 0 means "at the latest message". */
  scroll: Record<string, number>;
  /** Terminal tabs by project folder: their count, so the same number opens again. */
  terminals: Record<string, number>;
}

const EMPTY: Workspace = { activeId: null, panelOpen: null, panelTab: null, panelWidth: null, drafts: {}, attachments: {}, collapsedChildren: {}, collapsedPlatformSessions: {}, scroll: {}, terminals: {} };

function storage(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

/** The phone app keeps nothing: unsent text there would sit unencrypted in the browser. */
const PHONE = import.meta.env.MODE === 'remote';

export function restoreEnabled(): boolean {
  return !PHONE && storage()?.getItem(ENABLED_KEY) !== 'false';
}

export function setRestoreEnabled(on: boolean) {
  const s = storage();
  if (!s) return;
  s.setItem(ENABLED_KEY, String(on));
  if (!on) s.removeItem(KEY);
}

let current: Workspace | null = null;

/** What was saved, or an empty workspace when restoring is off or nothing was saved. */
export function loadWorkspace(): Workspace {
  if (current) return current;
  let saved: Partial<Workspace> = {};
  if (restoreEnabled()) {
    try {
      saved = JSON.parse(storage()?.getItem(KEY) ?? '{}') as Partial<Workspace>;
    } catch {
      saved = {};
    }
  }
  current = { ...EMPTY, ...saved, drafts: { ...(saved.drafts ?? {}) }, attachments: { ...(saved.attachments ?? {}) }, collapsedChildren: { ...(saved.collapsedChildren ?? {}) }, collapsedPlatformSessions: { ...(saved.collapsedPlatformSessions ?? {}) }, scroll: { ...(saved.scroll ?? {}) }, terminals: { ...(saved.terminals ?? {}) } };
  return current;
}

/** Keeps the last `KEEP` entries of a map, in insertion order. */
export function trim<T>(map: Record<string, T>): Record<string, T> {
  const keys = Object.keys(map);
  return keys.length <= KEEP ? map : Object.fromEntries(keys.slice(-KEEP).map((k) => [k, map[k]]));
}

let timer: ReturnType<typeof setTimeout> | null = null;

/** Changes the workspace and writes it a moment later, so typing does not write on every key. */
export function saveWorkspace(change: (w: Workspace) => void) {
  const w = loadWorkspace();
  change(w);
  w.drafts = trim(w.drafts);
  w.attachments = trim(w.attachments);
  w.collapsedChildren = trim(w.collapsedChildren);
  w.collapsedPlatformSessions = trim(w.collapsedPlatformSessions);
  w.scroll = trim(w.scroll);
  if (!restoreEnabled()) return;
  if (timer) clearTimeout(timer);
  timer = setTimeout(flushWorkspace, 400);
}

export function flushWorkspace() {
  if (timer) clearTimeout(timer);
  timer = null;
  if (!restoreEnabled() || !current) return;
  try {
    storage()?.setItem(KEY, JSON.stringify(current));
  } catch {
    // Storage full or gone: this run keeps it in memory.
  }
}

/** Puts a session's draft away: an empty one is forgotten. */
export function setDraft(sessionId: string, text: string) {
  saveWorkspace((w) => {
    delete w.drafts[sessionId];
    if (text) w.drafts[sessionId] = text;
  });
}

if (typeof addEventListener === 'function') addEventListener('pagehide', flushWorkspace);

/** For tests: forget what is in memory. */
export function resetWorkspaceCache() {
  current = null;
}
