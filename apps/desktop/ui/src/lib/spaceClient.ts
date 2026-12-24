// The embedded client has its own UI state and reaches its core only through its host.
import type { SocketLike } from '../transport/ws';
import { create } from 'zustand';
import type { SpaceSession } from '@protocol/SpaceSession';
import type { SpaceProject } from '@protocol/SpaceProject';
import type { UpdateView } from './updates';
import { setConfirmer } from '../remote/presence';
import { DEFAULT_BG, DEFAULT_BUBBLE, isBackground, isBubble } from './backgrounds';
type Theme = 'dark' | 'light';
export type SpaceBackgrounds = Record<Theme, string>;
export const useSpaceHistory = create<{ sessions: SpaceSession[]; projects: SpaceProject[]; update: UpdateView | null; theme: Theme | null; backgrounds: SpaceBackgrounds | null; bubbles: Record<Theme, string> | null; sidebarOff: boolean | null }>(() => ({ sessions: [], projects: [], update: null, theme: null, backgrounds: null, bubbles: null, sidebarOff: null }));
/** The host's background of each theme. Only an id this build knows for that theme is taken, the standard look otherwise: no colour or CSS ever comes from the message. */
export function spaceBackgrounds(value: unknown): SpaceBackgrounds | null {
  if (!value || typeof value !== 'object') return null;
  const data = value as Record<string, unknown>;
  return { dark: isBackground('dark', data.dark) ? data.dark : DEFAULT_BG, light: isBackground('light', data.light) ? data.light : DEFAULT_BG };
}
/** The host's message colour of each theme, by the same rule: only a name this build knows. */
export function spaceBubbles(value: unknown): Record<Theme, string> | null {
  if (!value || typeof value !== 'object') return null;
  const data = value as Record<string, unknown>;
  return { dark: isBubble(data.dark) ? data.dark : DEFAULT_BUBBLE, light: isBubble(data.light) ? data.light : DEFAULT_BUBBLE };
}
const params = new URLSearchParams(globalThis.location?.search ?? '');
const channel = params.get('channel');
export const spaceClient = typeof window !== 'undefined' && window.parent !== window && /^[a-f0-9-]{36}$/i.test(channel ?? '') && /^[a-f0-9]{32}$/i.test(params.get('space') ?? '') ? params.get('space') : null;
const target = () => location.origin === 'null' ? '*' : location.origin;
export function tellSpaceHost(type: string, data: Record<string, unknown> = {}) {
  parent.postMessage({ h: 'henia.space.v1', space_id: spaceClient, channel, type, ...data }, target());
}
function fromHost(event: MessageEvent) {
  return event.source === parent && event.origin === location.origin && event.data?.h === 'henia.space.v1' && event.data?.space_id === spaceClient && event.data?.channel === channel;
}

export interface SpaceFileResult { scope: number; data?: string; files?: { name: string; is_dir: boolean }[]; truncated?: boolean }

export function spaceFiles(project: string, path: string, read = false): Promise<SpaceFileResult> {
  if (!spaceClient) return Promise.reject(new Error('Office host is unavailable.'));
  return new Promise((resolve, reject) => {
    const id = crypto.randomUUID();
    const finish = (error?: string, value?: SpaceFileResult) => {
      clearTimeout(timer); removeEventListener('message', receive);
      if (error) reject(new Error(error)); else resolve(value!);
    };
    const receive = (event: MessageEvent) => {
      if (!fromHost(event)) return;
      if (event.data.type === 'closed') { finish('The Office connection was closed.'); return; }
      if (event.data.type !== 'files' || event.data.id !== id) return;
      if (event.data.error) finish(String(event.data.error));
      else if (event.data.result?.scope !== 1) finish('Update the Office bridge for protected document access.');
      else finish(undefined, event.data.result);
    };
    const timer = setTimeout(() => finish('Office files did not answer. Update the host and Python bridge for document access.'), 30000);
    addEventListener('message', receive);
    tellSpaceHost('files', { id, project, path, read });
  });
}
export interface SpaceEditResult { scope: number; data?: string; hash?: string; eol?: string; bom?: boolean; size?: number; files?: { name: string; is_dir: boolean }[]; truncated?: boolean; created?: boolean }
export type SpaceEditRequest = { action: 'list' | 'read' | 'mkdir' | 'write'; path: string; data?: string; expectedHash?: string; create?: boolean };

/** Manual editing of a workspace file through the desktop shell. The text and the hash go
 * only to the shell and the bridge: they are never logged here. */
export function spaceEdit(project: string, request: SpaceEditRequest): Promise<SpaceEditResult> {
  if (!spaceClient) return Promise.reject(new Error('Office host is unavailable.'));
  return new Promise((resolve, reject) => {
    const id = crypto.randomUUID();
    const finish = (error?: string, value?: SpaceEditResult) => {
      clearTimeout(timer); removeEventListener('message', receive);
      if (error) reject(new Error(error)); else resolve(value!);
    };
    const receive = (event: MessageEvent) => {
      if (!fromHost(event)) return;
      if (event.data.type === 'closed') { finish('The Office connection was closed.'); return; }
      if (event.data.type !== 'edit' || event.data.id !== id) return;
      if (event.data.error) finish(String(event.data.error));
      else if (event.data.result?.scope !== 2) finish('Update the Office Python bridge to edit files.');
      else finish(undefined, event.data.result);
    };
    const timer = setTimeout(() => finish('Office files did not answer. Update Henia and the Office Python bridge.'), 30000);
    addEventListener('message', receive);
    tellSpaceHost('edit', { id, project, action: request.action, path: request.path, data: request.data, expected_hash: request.expectedHash, create: request.create === true });
  });
}
if (spaceClient) addEventListener('message', (event) => {
  if (fromHost(event) && event.data.type === 'theme' && (event.data.theme === 'dark' || event.data.theme === 'light')) useSpaceHistory.setState({ theme: event.data.theme });
  if (fromHost(event) && event.data.type === 'sidebar' && typeof event.data.off === 'boolean') useSpaceHistory.setState({ sidebarOff: event.data.off });
  if (fromHost(event) && event.data.type === 'background') { const backgrounds = spaceBackgrounds(event.data.backgrounds); if (backgrounds) useSpaceHistory.setState({ backgrounds, bubbles: spaceBubbles(event.data.bubbles) ?? useSpaceHistory.getState().bubbles }); }
  if (fromHost(event) && event.data.type === 'update') useSpaceHistory.setState({ update: event.data.view });
  if (fromHost(event) && event.data.type === 'history' && Array.isArray(event.data.sessions) && Array.isArray(event.data.projects)) {
    useSpaceHistory.setState({ sessions: event.data.sessions, projects: event.data.projects });
  }
});

/** Listens to one kind of message of the shell. */
export function onSpaceHost(type: string, listener: (data: Record<string, unknown>) => void): () => void {
  const receive = (event: MessageEvent) => { if (fromHost(event) && event.data.type === type) listener(event.data); };
  addEventListener('message', receive);
  return () => removeEventListener('message', receive);
}

export function followSpaceTheme(apply: (theme: Theme) => void) {
  if (!spaceClient) return;
  const update = () => { const theme = useSpaceHistory.getState().theme; if (theme) apply(theme); };
  const unsubscribe = useSpaceHistory.subscribe((state, previous) => { if (state.theme !== previous.theme) update(); });
  update();
  return unsubscribe;
}

/**
 * The session list is folded in the page the same as in the shell: one value for every workspace.
 * The shell's value is applied here, and a fold made inside the page (Ctrl+B, the palette) is told to it.
 */
export function syncSpaceSidebar(store: { get(): boolean; set(off: boolean): void; subscribe(listener: (off: boolean) => void): () => void }) {
  if (!spaceClient) return;
  const fromShell = useSpaceHistory.subscribe((state, previous) => {
    if (state.sidebarOff !== previous.sidebarOff && state.sidebarOff !== null && state.sidebarOff !== store.get()) store.set(state.sidebarOff);
  });
  const toShell = store.subscribe((off) => {
    if (off === useSpaceHistory.getState().sidebarOff) return;
    useSpaceHistory.setState({ sidebarOff: off });
    tellSpaceHost('sidebar', { off });
  });
  return () => { fromShell(); toShell(); };
}

/**
 * The context panel of the page is opened and closed from the title bar of the shell, and what the
 * page does with it is told back, so the button there shows the state.
 */
export function syncSpacePanel(store: { get(): boolean; set(open: boolean): void; subscribe(listener: (open: boolean) => void): () => void }) {
  if (!spaceClient) return;
  const receive = (event: MessageEvent) => {
    if (fromHost(event) && event.data.type === 'panel' && typeof event.data.open === 'boolean' && event.data.open !== store.get()) store.set(event.data.open);
  };
  addEventListener('message', receive);
  tellSpaceHost('panel', { open: store.get() });
  const unsubscribe = store.subscribe((open) => tellSpaceHost('panel', { open }));
  return () => { removeEventListener('message', receive); unsubscribe(); };
}

export function scopedStorage(backing: Storage, prefix: string): Storage {
  const keys = () => Array.from({ length: backing.length }, (_, i) => backing.key(i)!).filter((k) => k.startsWith(prefix));
  return {
    get length() { return keys().length; },
    key(index) { return keys()[index]?.slice(prefix.length) ?? null; },
    getItem(key) { return backing.getItem(prefix + key); },
    setItem(key, value) { backing.setItem(prefix + key, value); },
    removeItem(key) { backing.removeItem(prefix + key); },
    clear() { keys().forEach((key) => backing.removeItem(key)); },
  };
}

export async function prepareSpaceClient() {
  if (!spaceClient) return;
  if (import.meta.env.MODE === 'remote') setConfirmer(() => new Promise<boolean>((resolve) => {
    const id = crypto.randomUUID();
    const finish = (ok: boolean) => { clearTimeout(timer); removeEventListener('message', receive); resolve(ok); };
    const receive = (event: MessageEvent) => { if (fromHost(event) && event.data.type === 'presence' && event.data.id === id) finish(event.data.ok === true); };
    const timer = setTimeout(() => finish(false), 90000);
    addEventListener('message', receive);
    tellSpaceHost('presence', { id });
  }));
  document.documentElement.classList.add('space-client');
  const context = await new Promise<{ projects: string[]; projectPath: string; theme: string; backgrounds?: unknown; bubbles?: unknown; locale: string | null }>((resolve, reject) => {
    const listen = (event: MessageEvent) => { if (fromHost(event) && event.data.type === 'context' && Array.isArray(event.data.projects) && event.data.projects.every((p: unknown) => typeof p === 'string') && typeof event.data.projectPath === 'string') { clearInterval(retry); clearTimeout(timeout); removeEventListener('message', listen); resolve(event.data); } };
    addEventListener('message', listen);
    const retry = setInterval(() => tellSpaceHost('context'), 250);
    const timeout = setTimeout(() => { clearInterval(retry); removeEventListener('message', listen); tellSpaceHost('startup-failed'); reject(new Error('The workspace host did not answer.')); }, 60000);
    tellSpaceHost('context');
  });
  const values = new Map<string, string>();
  const memory: Storage = { get length() { return values.size; }, key: (i) => [...values.keys()][i] ?? null, getItem: (key) => values.get(key) ?? null, setItem: (key, value) => { values.set(key, value); }, removeItem: (key) => { values.delete(key); }, clear: () => values.clear() };
  const backing = import.meta.env.MODE === 'remote' ? memory : localStorage;
  const storage = scopedStorage(backing, `henia.space.${spaceClient}.`);
  Object.defineProperty(window, 'localStorage', { value: storage, configurable: true });
  const readProjects = (key: string): string[] => {
    try { const value: unknown = JSON.parse(storage.getItem(key) ?? '[]'); return Array.isArray(value) ? value.filter((p): p is string => typeof p === 'string') : []; } catch { return []; }
  };
  const saved = readProjects('henia.projects');
  const old = readProjects('henia.space.projects');
  storage.setItem('henia.projects', JSON.stringify([...new Set([...saved.filter((p) => !old.includes(p)), ...context.projects])]));
  storage.setItem('henia.space.projects', JSON.stringify(context.projects));
  storage.setItem('henia.projects.userManaged', 'true');
  storage.setItem('henia.space.preferredProject', JSON.stringify(context.projectPath));
  const theme = useSpaceHistory.getState().theme ?? (context.theme === 'light' ? 'light' : 'dark');
  storage.setItem('henia.theme', JSON.stringify(theme));
  useSpaceHistory.setState({ theme, backgrounds: spaceBackgrounds(context.backgrounds) ?? useSpaceHistory.getState().backgrounds, bubbles: spaceBubbles(context.bubbles) ?? useSpaceHistory.getState().bubbles });
  // The fold of the session list is the shell's: the page starts the way the shell has it.
  const sidebarOff = (context as { sidebarOff?: unknown }).sidebarOff === true;
  storage.setItem('henia.sidebarOff', JSON.stringify(sidebarOff));
  useSpaceHistory.setState({ sidebarOff });
  if (context.locale) storage.setItem('henia.locale', context.locale);
}

export class SpaceSocket implements SocketLike {
  readyState: number = WebSocket.CONNECTING;
  onmessage: ((event: MessageEvent) => void) | null = null;
  onclose: ((event: CloseEvent) => void) | null = null;
  private id = crypto.randomUUID();
  private retry: ReturnType<typeof setInterval>;
  constructor() {
    addEventListener('message', this.receive);
    this.retry = setInterval(() => { if (this.readyState === WebSocket.CONNECTING) tellSpaceHost('open', { connection_id: this.id }); }, 1000);
    tellSpaceHost('open', { connection_id: this.id });
  }
  private receive = (event: MessageEvent) => {
    if (!fromHost(event) || event.data.connection_id !== this.id) return;
    if (event.data.type === 'data' && typeof event.data.data === 'string') {
      clearInterval(this.retry); this.readyState = WebSocket.OPEN;
      this.onmessage?.(new MessageEvent('message', { data: event.data.data }));
    } else if (event.data.type === 'closed') this.finish(event.data.code ?? 1006);
  };
  private finish(code: number) {
    clearInterval(this.retry); removeEventListener('message', this.receive); this.readyState = WebSocket.CLOSED;
    this.onclose?.(new CloseEvent('close', { code }));
  }
  send(data: string) { tellSpaceHost('send', { connection_id: this.id, data }); }
  close() { tellSpaceHost('close', { connection_id: this.id }); this.finish(1000); }
}
