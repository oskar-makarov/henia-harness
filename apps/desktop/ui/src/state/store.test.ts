import { beforeEach, expect, it, vi } from 'vitest';
import type { ConnectionState, PermissionRequest, SessionInfo, SessionSnapshot } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { reduce, type HistoryPage } from './reducer';

const io = vi.hoisted(() => ({ request: vi.fn(), presence: vi.fn(), states: new Set<(state: ConnectionState) => void>() }));
vi.mock('../remote/presence', () => ({ confirmPresence: io.presence }));
vi.mock('../transport', () => ({ remoteClient: true, isDesktop: false, transport: {
  request: io.request, subscribe: vi.fn(() => () => undefined),
  onState: (listener: (state: ConnectionState) => void) => { io.states.add(listener); return () => io.states.delete(listener); },
} }));
vi.mock('../lib/spaceClient', async (original) => ({ ...await original<typeof import('../lib/spaceClient')>(), spaceClient: 'office', tellSpaceHost: vi.fn() }));

const a: SessionInfo = { ...MAIN_SESSION, id: 'a', title: 'A', project_path: '/p', state: 'done', updated_at: 2,
  permission_mode: 'ask', provider_id: null, model: null, model_info: null, context_tokens: 0, last_error: null, created_at: 1,
};
const b = { ...a, id: 'b', title: 'B', updated_at: 1 };
const snapshot = (info: SessionInfo): SessionSnapshot => ({ info, messages: [], streaming: null, history: [], queued: [], forks: [], plan: [], pending_permission: null });
const page = (session: SessionSnapshot): { page: HistoryPage } => ({ page: { session, entries: [], message_order: session.messages.map(m => m.id), checkpoints: [], deferred_messages: [], snapshot_ref: null, cursor: null, revision: 'fixture' } });
function deferred<T>() { let resolve!: (value: T) => void; let reject!: (error: Error) => void; const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; }); return { promise, resolve, reject }; }
let useApp: typeof import('./store').useApp;
const emit = (state: ConnectionState) => io.states.forEach((listener) => listener(state));
const reads = () => io.request.mock.calls.map(([command]) => command).filter((c) => c.type === 'GetSessionPage').map((c) => c.session_id);

beforeEach(async () => {
  vi.resetModules(); io.states.clear(); io.request.mockReset(); io.presence.mockReset().mockResolvedValue(true);
  vi.stubGlobal('localStorage', { getItem: () => null, setItem: vi.fn(), removeItem: vi.fn() });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn() }));
  vi.stubGlobal('location', { search: '' });
  io.request.mockImplementation(async (command: { type: string; session_id?: string }) => {
    if (command.type === 'ListSessions') return { sessions: [a, b] };
    if (command.type === 'GetSessionPage') return page(snapshot(command.session_id === 'a' ? a : b));
    throw Error(`Unexpected ${command.type}`);
  });
  ({ useApp } = await import('./store'));
  useApp.setState({ summaries: [a, b], projects: ['/p'], projectPath: '/p' });
});

const permission: PermissionRequest = { request_id: 'permission-ack', call_id: 'own-edit', tool: 'Editing files',
  kind: 'edit', command: null, path: '/p/notes.txt', paths: ['/p/notes.txt'], paths_incomplete: false,
  can_always: false, title: 'Editing files',
};

for (const theme of ['dark', 'light'] as const) {
  for (const sameState of [true, false]) {
    it(`host ${theme} theme repairs the embedded document with ${sameState ? 'matching' : 'different'} store state without changing its parent`, async () => {
      const { tellSpaceHost } = await import('../lib/spaceClient');
      const other = theme === 'dark' ? 'light' : 'dark';
      const parentRoot = { dataset: { theme: other } };
      const root = { dataset: { theme: other }, setAttribute: vi.fn(), removeAttribute: vi.fn() };
      const own = { documentElement: root, querySelectorAll: vi.fn(() => []), defaultView: { requestAnimationFrame: vi.fn(() => 1), cancelAnimationFrame: vi.fn() } };
      vi.stubGlobal('document', own);
      vi.stubGlobal('parent', { document: { documentElement: parentRoot, querySelectorAll: vi.fn(() => []) } });
      useApp.setState({ theme: sameState ? theme : other });
      vi.mocked(tellSpaceHost).mockClear();
      try {
        useApp.getState().setTheme(theme, true);
        expect(root.dataset.theme).toBe(theme);
        expect(useApp.getState().theme).toBe(theme);
        expect(parentRoot.dataset.theme).toBe(other);
        expect(own.querySelectorAll).toHaveBeenCalledWith('.space-runtime iframe');
        expect(tellSpaceHost).not.toHaveBeenCalled();
      } finally { vi.unstubAllGlobals(); }
    });
  }
}

async function openPermission() {
  io.request.mockResolvedValueOnce(page({ ...snapshot({ ...a, state: 'waiting_for_user' }), pending_permission: permission }));
  await useApp.getState().open('a');
  io.request.mockClear();
}
function permissionDecision(session = 'a') {
  const item = useApp.getState().sessions[session]?.items.find((it) => it.type === 'permission' && it.id === permission.request_id);
  if (!item || item.type !== 'permission') throw Error('Missing fixture permission');
  return item.decision;
}

it('permission ACK keeps the actual store pending until the RPC resolves', async () => {
  await openPermission();
  const held = deferred<{ type: 'Ok' }>();
  io.request.mockImplementationOnce(() => held.promise);
  const operation = useApp.getState().resolvePermission(permission.request_id, 'deny');
  let finished = false;
  const completed = Promise.resolve(operation).then(() => { finished = true; });
  await Promise.resolve();
  const before = { decision: permissionDecision(), finished };
  held.resolve({ type: 'Ok' }); await completed;
  expect(before).toEqual({ decision: null, finished: false });
  expect(operation).toBeInstanceOf(Promise);
  expect(permissionDecision()).toBe('deny');
  expect(io.request).toHaveBeenCalledExactlyOnceWith({ type: 'ResolvePermission', session_id: 'a', request_id: permission.request_id, decision: { type: 'Deny' } });
});

it('permission ACK rejection preserves pending, propagates the error, and permits retry', async () => {
  await openPermission();
  const held = deferred<{ type: 'Ok' }>();
  io.request.mockImplementationOnce(() => held.promise);
  const failure = Error('fixture RPC failed');
  let rejected: unknown;
  const completed = Promise.resolve(useApp.getState().resolvePermission(permission.request_id, 'deny')).catch((error) => { rejected = error; });
  held.reject(failure); await completed;
  await vi.waitFor(() => expect(useApp.getState().toast).toBe('fixture RPC failed'));
  expect(permissionDecision()).toBeNull();
  expect(rejected).toBe(failure);
  io.request.mockResolvedValueOnce({ type: 'Ok' });
  await useApp.getState().resolvePermission(permission.request_id, 'deny');
  expect(permissionDecision()).toBe('deny');
  expect(io.request).toHaveBeenCalledTimes(2);
});

it('permission ACK targets the child but settles the original chat after a session switch', async () => {
  await openPermission();
  const held = deferred<{ type: 'Ok' }>();
  io.request.mockImplementationOnce(() => held.promise);
  const operation = useApp.getState().resolvePermission(permission.request_id, 'allow_once', undefined, 'child');
  await vi.waitFor(() => expect(io.request).toHaveBeenCalledWith({ type: 'ResolvePermission', session_id: 'child', request_id: permission.request_id, decision: { type: 'AllowOnce' } }));
  await useApp.getState().open('b');
  const before = permissionDecision();
  held.resolve({ type: 'Ok' }); await Promise.resolve(operation);
  expect(before).toBeNull();
  expect(permissionDecision()).toBe('allow_once');
  expect(useApp.getState().activeId).toBe('b');
  expect(useApp.getState().sessions.b.items.some((it) => it.type === 'permission')).toBe(false);
});

it('permission ACK cannot overwrite an authoritative stopped decision', async () => {
  await openPermission();
  const held = deferred<{ type: 'Ok' }>();
  io.request.mockImplementationOnce(() => held.promise);
  const operation = useApp.getState().resolvePermission(permission.request_id, 'deny');
  useApp.setState((state) => ({ sessions: { ...state.sessions, a: reduce(state.sessions.a, {
    type: 'TurnFinished', reason: 'stopped', cost: null, usage_known: false,
    usage: { prompt_tokens: 0, completion_tokens: 0, reasoning_tokens: 0 },
  }, Date.now()) } }));
  held.resolve({ type: 'Ok' }); await Promise.resolve(operation);
  expect(permissionDecision()).toBe('stopped');
});

it('permission ACK does not resurrect a session cache removed while the RPC is pending', async () => {
  await openPermission();
  const held = deferred<{ type: 'Ok' }>();
  io.request.mockImplementationOnce(() => held.promise);
  const operation = useApp.getState().resolvePermission(permission.request_id, 'deny');
  useApp.setState({ sessions: {} });
  held.resolve({ type: 'Ok' }); await Promise.resolve(operation);
  expect(useApp.getState().sessions.a).toBeUndefined();
});

it('permission ACK cancelled presence sends nothing and leaves retry available', async () => {
  await openPermission();
  io.presence.mockResolvedValueOnce(false);
  await useApp.getState().resolvePermission(permission.request_id, 'allow_once');
  expect(io.request).not.toHaveBeenCalled();
  expect(permissionDecision()).toBeNull();
});

it('coalesces concurrent opens and waits for the same snapshot acknowledgment', async () => {
  const held = deferred<{ page: HistoryPage }>();
  io.request.mockImplementationOnce(() => held.promise);
  const first = useApp.getState().open('a'), second = useApp.getState().open('a');
  expect(reads()).toEqual(['a']);
  expect(io.request).toHaveBeenCalledWith({ type: 'GetSessionPage', session_id: 'a', cursor: null }, { timeoutMs: 30_000 });
  let finished = false; void second.then(() => { finished = true; });
  await Promise.resolve(); expect(finished).toBe(false);
  held.resolve(page(snapshot(a)));
  await Promise.all([first, second]);
  expect(useApp.getState().sessions.a.summary.id).toBe('a');
});

it('keeps the parent and later permissions when one child snapshot fails', async () => {
  const child = { ...b, id: 'bad', parent_id: 'a', kind: 'subagent' as const, state: 'waiting_for_user' as const };
  const good = { ...child, id: 'good' };
  const request = { request_id: 'p', call_id: 'c', tool: 'ui_check', kind: 'site' as const, command: 'http://localhost:5224', path: null, can_always: true, title: null };
  useApp.setState({ summaries: [a, child, good] });
  io.request.mockImplementation(async (command) => {
    if (command.session_id === 'bad') throw Error('missing child');
    return page({ ...snapshot(command.session_id === 'a' ? a : good), pending_permission: command.session_id === 'good' ? request : null });
  });
  await expect(useApp.getState().open('a')).resolves.toBeUndefined();
  expect(reads()).toEqual(['a', 'bad', 'good']);
  expect(useApp.getState().sessions.a.summary.id).toBe('a');
  expect(useApp.getState().sessions.a.items.some((item) => item.type === 'permission' && item.owner === 'good')).toBe(true);
});

it('does not load further children after a stale generation rejects', async () => {
  await useApp.getState().init(); emit('open');
  const child = { ...b, id: 'bad', parent_id: 'a', kind: 'subagent' as const, state: 'waiting_for_user' as const };
  let reject!: (error: Error) => void;
  const held = new Promise<never>((_, fail) => { reject = fail; });
  useApp.setState({ sessions: {}, summaries: [a, child, { ...child, id: 'later' }] });
  io.request.mockImplementation(async (command) => command.session_id === 'a' ? page(snapshot(a)) : held);
  io.request.mockClear();
  const opening = useApp.getState().open('a');
  await vi.waitFor(() => expect(reads()).toEqual(['a', 'bad']));
  emit('closed'); reject(Error('disconnected'));
  await expect(opening).resolves.toBeUndefined();
  expect(reads()).toEqual(['a', 'bad']);
});

it('resyncs only the active chat and reloads invalidated history when reopened', async () => {
  await useApp.getState().init(); emit('open');
  await useApp.getState().open('b'); await useApp.getState().open('a');
  io.request.mockClear(); emit('closed'); emit('open');
  await vi.waitFor(() => expect(reads()).toEqual(['a']));
  await vi.waitFor(() => expect(useApp.getState().sessions.b).toBeUndefined());
  await useApp.getState().open('b');
  expect(reads()).toEqual(['a', 'b']);
  expect(io.request.mock.calls.some(([c]) => c.type === 'SendMessage')).toBe(false);
});

it('ignores a snapshot started before disconnect instead of resurrecting an inactive cache', async () => {
  await useApp.getState().init(); emit('open');
  const old = deferred<{ page: HistoryPage }>();
  io.request.mockImplementationOnce(() => old.promise);
  const pending = useApp.getState().open('b');
  emit('closed'); await useApp.getState().open('a'); emit('open');
  await vi.waitFor(() => expect(useApp.getState().sessions.b).toBeUndefined());
  old.resolve(page(snapshot({ ...b, title: 'obsolete' }))); await pending;
  expect(useApp.getState().sessions.b).toBeUndefined();
  await useApp.getState().open('b');
  expect(useApp.getState().sessions.b.summary.title).toBe('B');
});

it('uses the current active chat if the user switches while the reconnect list is pending', async () => {
  await useApp.getState().init(); emit('open');
  await useApp.getState().open('b'); await useApp.getState().open('a');
  const listed = deferred<{ sessions: SessionInfo[] }>();
  io.request.mockImplementationOnce(() => listed.promise);
  io.request.mockClear(); emit('closed'); emit('open');
  await useApp.getState().open('b'); listed.resolve({ sessions: [a, b] });
  await vi.waitFor(() => expect(reads()).toEqual(['b']));
  expect(useApp.getState().activeId).toBe('b');
  expect(useApp.getState().sessions.a).toBeUndefined();
});

it('updates the Office project picker without changing the active chat or selected folder', async () => {
  await useApp.getState().init();
  await useApp.getState().open('a');
  const { useSpaceHistory } = await import('../lib/spaceClient');
  useSpaceHistory.setState({ projects: [{ id: 'old', name: 'Current', path: '/p', repo: null }] });
  useApp.setState({ projects: ['/p', '/manually-opened'] });
  const active = useApp.getState().sessions.a;
  useSpaceHistory.setState({ projects: [
    { id: 'old', name: 'Current', path: '/p', repo: null },
    { id: 'new', name: 'New repository', path: '/new-project', repo: null },
  ] });
  expect(useApp.getState().projects).toEqual(['/manually-opened', '/p', '/new-project']);
  expect(useApp.getState().activeId).toBe('a');
  expect(useApp.getState().projectPath).toBe('/p');
  expect(useApp.getState().sessions.a).toBe(active);
});
