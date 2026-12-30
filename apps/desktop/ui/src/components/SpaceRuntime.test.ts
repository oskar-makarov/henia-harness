import type { ReactElement, ReactNode } from 'react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Space } from '@protocol/Space';
import type { Command, ConnectionState, Event as CoreEvent, SessionSnapshot } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import type { WsTransport } from '../transport/ws';
import { failStart, finish, reach, useStartup } from '../lib/startup';

const h = vi.hoisted(() => ({
  slots: [] as unknown[], cursor: 0,
  effects: [] as (() => void)[], cleanup: new Map<number, () => void>(),
  request: vi.fn(), event: null as null | ((id: string, event: CoreEvent) => void),
  state: null as null | ((state: ConnectionState) => void), subscriptions: 0,
  created: [] as unknown[], sockets: [] as unknown[], remote: false,
}));
vi.mock('../transport/ws', async (original) => {
  const actual = await original<typeof import('../transport/ws')>();
  return { ...actual, WsTransport: class extends actual.WsTransport {
    constructor(...args: ConstructorParameters<typeof actual.WsTransport>) {
      const open = args[1];
      if (open) args[1] = () => { const socket = open(); h.sockets.push(socket); return socket; };
      super(...args); h.created.push(this);
    }
  } };
});
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useRef: (value: unknown) => {
    const i = h.cursor++;
    return h.slots[i] ??= { current: value };
  },
  useState: (value: unknown) => {
    const i = h.cursor++;
    if (!(i in h.slots)) h.slots[i] = typeof value === 'function' ? value() : value;
    return [h.slots[i], (next: unknown) => { h.slots[i] = typeof next === 'function' ? next(h.slots[i]) : next; }];
  },
  useEffect: (callback: () => void | (() => void), deps: unknown[]) => {
    const i = h.cursor++, previous = h.slots[i] as unknown[] | undefined;
    h.slots[i] = deps;
    if (!previous || deps.some((value, index) => value !== previous[index])) h.effects.push(() => {
      h.cleanup.get(i)?.(); h.cleanup.delete(i);
      const cleanup = callback(); if (cleanup) h.cleanup.set(i, cleanup);
    });
  },
}));
vi.mock('../transport', () => ({ get remoteClient() { return h.remote; }, isDesktop: false, transport: {
  request: (command: Command) => h.request(command),
  subscribe: (listener: typeof h.event) => { h.event = listener; return () => { h.event = null; }; },
  onState: (listener: typeof h.state) => { h.state = listener; return () => { h.state = null; }; },
} }));
vi.mock('../state/store', () => ({ useApp: {
  getState: () => ({ theme: 'dark', setTheme: vi.fn() }),
  subscribe: () => { h.subscriptions++; return () => { h.subscriptions--; }; },
} }));
vi.mock('../state/spaces', () => ({ useSpaces: {
  getState: () => ({ activeId: '0123456789abcdef0123456789abcdef', projectId: 'project', replace: vi.fn() }),
  setState: vi.fn(),
} }));
vi.mock('../lib/updates', () => ({ useUpdates: {
  getState: () => ({ view: null }),
  subscribe: () => { h.subscriptions++; return () => { h.subscriptions--; }; },
} }));
vi.mock('../i18n', () => ({ t: (key: string) => key }));
vi.mock('./ui', () => ({ Icon: () => null }));

import { reconnectSpace, SpaceRuntime } from './SpaceRuntime';

type Element = ReactElement<Record<string, unknown>>;
type Listener = (event: MessageEvent | Event) => void;
const space: Space = { id: '0123456789abcdef0123456789abcdef', name: 'Fixture', adapter: 'web_platform', url: 'https://fixture.test', runtime_url: 'https://runtime.test', projects: [{ id: 'project', name: 'Fixture', repo: null, path: '/fixture' }], engines: [], connected: true, error: null, policy: {} as Space['policy'] };
const roots: WsTransport[] = [];
let destroyHost = () => {};
function elements(node: ReactNode): Element[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const item = node as Element;
  return [item, ...elements(item.props.children as ReactNode)];
}

async function fixture(held = false, holdRpc: 'ListSessions' | 'GetSession' | null = null) {
  const listeners = new Map<string, Set<Listener>>();
  const messages: Record<string, unknown>[] = [];
  const hostMessages: Record<string, unknown>[] = [];
  const calls: Command[] = [];
  let catalog = space;
  let tree: Element;
  let releaseOpen = () => {};
  const hold = new Promise<void>(resolve => { releaseOpen = resolve; });
  let holdOpening = held;
  const pendingReplies: (() => void)[] = [];
  const snapshot: SessionSnapshot = { info: { ...MAIN_SESSION, id: 'fixture-session', title: 'Fixture', project_path: '/fixture', state: 'idle', permission_mode: 'ask', provider_id: null, model: null, model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1 }, messages: [], streaming: null, history: [], queued: [], forks: [], plan: [], pending_permission: null };
  const hostListeners = new Set<Listener>(), documentListeners = new Set<Listener>();
  let renderingHost = false;
  const emit = (type: string, event: MessageEvent | Event) => { for (const listener of [...(listeners.get(type) ?? [])]) listener(event); };
  const host = { postMessage: (data: Record<string, unknown>) => {
    messages.push(data);
    emit('message', { source: child, origin: 'https://fixture.test', data } as unknown as MessageEvent);
  } };
  const childWindow = () => ({ parent: host, postMessage: (data: Record<string, unknown>) => { hostMessages.push(data); emit('message', { source: host, origin: 'https://fixture.test', data } as unknown as MessageEvent); } });
  let child = childWindow();
  vi.stubGlobal('window', child); vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { href: 'https://fixture.test/', origin: 'https://fixture.test', search: '' });
  vi.stubGlobal('addEventListener', (type: string, listener: Listener) => { if (!listeners.has(type)) listeners.set(type, new Set()); listeners.get(type)!.add(listener); (renderingHost ? hostListeners : documentListeners).add(listener); });
  vi.stubGlobal('removeEventListener', (type: string, listener: Listener) => { listeners.get(type)?.delete(listener); hostListeners.delete(listener); documentListeners.delete(listener); });
  vi.stubGlobal('dispatchEvent', (event: Event) => { emit(event.type, event); return true; });
  vi.stubGlobal('CloseEvent', class extends Event { code: number; constructor(type: string, init: { code: number }) { super(type); this.code = init.code; } });
  vi.stubGlobal('document', { documentElement: { classList: { add: vi.fn() } }, visibilityState: 'visible',
    addEventListener: (type: string, listener: Listener) => globalThis.addEventListener(type, listener),
    removeEventListener: (type: string, listener: Listener) => globalThis.removeEventListener(type, listener),
  });
  const saved = new Map<string, string>();
  vi.stubGlobal('localStorage', { get length() { return saved.size; }, key: (i: number) => [...saved.keys()][i] ?? null, getItem: (key: string) => saved.get(key) ?? null, setItem: (key: string, value: string) => saved.set(key, value), removeItem: (key: string) => saved.delete(key), clear: () => saved.clear() });
  const send = (connection_id: string, data: unknown) => h.event?.('', { type: 'SpaceCoreMessage', space_id: space.id, connection_id, data: JSON.stringify(data) });
  h.request.mockImplementation(async (command: Command) => {
    calls.push(command);
    if (command.type === 'OpenSpace' || command.type === 'RefreshSpace') return { type: 'Space', space };
    if (command.type === 'RefreshSpaceProjects') return { type: 'Space', space: catalog };
    if (command.type === 'ListSpaceSessions') return { type: 'SpaceSessions', sessions: [] };
    if (command.type === 'OpenSpaceRuntime') {
      if (holdOpening) await hold;
      queueMicrotask(() => send(command.connection_id, { kind: 'hello', protocol_version: 1 }));
    }
    if (command.type === 'SpaceCoreSend') {
      const input = JSON.parse(command.data) as { id: number; command: { type: string } };
      const reply = () => send(command.connection_id, { kind: 'response', id: input.id, result: input.command.type === 'GetSession' ? { type: 'Session', session: snapshot } : { type: 'Sessions', sessions: [snapshot.info] }, error: null });
      if (input.command.type === holdRpc) pendingReplies.push(reply);
      else queueMicrotask(reply);
    }
    return { type: 'Ok' };
  });
  const render = () => {
    h.cursor = 0; tree = SpaceRuntime({ space });
    const frame = elements(tree).find(item => item.type === 'iframe')!;
    (frame.props.ref as { current: unknown }).current = { contentWindow: child };
    renderingHost = true;
    try { h.effects.splice(0).forEach(effect => effect()); } finally { renderingHost = false; }
    return frame;
  };
  let url: URL, inner: WsTransport, startup: Promise<void>;
  let realmStartup = { useStartup, reach, finish, failStart };
  let startupSubscription = () => {};
  const bootDocument = async (fresh: boolean) => {
    if (fresh) {
      startupSubscription(); inner.close(); roots.splice(roots.indexOf(inner), 1);
      for (const listener of documentListeners) for (const set of listeners.values()) set.delete(listener);
      documentListeners.clear();
      vi.resetModules();
      child = childWindow(); vi.stubGlobal('window', child);
      realmStartup = await import('../lib/startup');
      // Новый модуль создаёт собственный startup; старый error/done не reset вручную.
      expect(realmStartup.useStartup.getState()).toMatchObject({ done: false, error: null });
    }
    const frame = render(); url = new URL(frame.props.src as string);
    vi.stubGlobal('location', { href: url.href, search: url.search, origin: url.origin });
    const client = await import('../lib/spaceClient');
    await client.prepareSpaceClient();
    expect(calls.map(call => call.type).slice(0, 2)).toEqual(['OpenSpace', 'RefreshSpace']);
    startupSubscription = realmStartup.useStartup.subscribe(state => {
      if (state.error) client.tellSpaceHost('startup-failed', { error: state.error });
      else if (state.done) client.tellSpaceHost('ready');
      else client.tellSpaceHost('startup-stage', { stage: state.stage });
    });
    const application = await vi.importActual<typeof import('../transport')>('../transport');
    expect(await application.transportMode).toBe('space');
    inner = h.created.at(-1) as WsTransport; roots.push(inner);
    const currentStartup = realmStartup;
    startup = (async () => {
      currentStartup.reach('load');
      await application.transport.request({ type: 'ListSessions' });
      await application.transport.request({ type: 'GetSession', session_id: snapshot.info.id });
      currentStartup.finish();
    })();
    void startup.catch(error => currentStartup.failStart(String(error)));
  };
  await bootDocument(false);
  const sockets = h.sockets as { readyState: number }[];
  const flush = async () => { await vi.advanceTimersByTimeAsync(0); render(); };
  await flush();
  destroyHost = () => { startupSubscription(); for (const cleanup of h.cleanup.values()) cleanup(); h.cleanup.clear(); releaseOpen(); };
  return {
    calls, messages, hostMessages, sockets, flush,
    catalog: (projects: Space['projects']) => { catalog = { ...space, projects }; },
    get inner() { return inner; }, get startup() { return startup; },
    releaseOpen: () => { holdOpening = false; releaseOpen(); },
    releaseReplies: () => pendingReplies.splice(0).forEach(reply => reply()),
    reload: async (keepHeld = false) => { holdOpening = keepHeld; holdRpc = null; await bootDocument(true); await flush(); },
    startupState: () => realmStartup.useStartup.getState(),
    frame: () => render(),
    shown: () => JSON.stringify(tree),
    alert: () => elements(tree).find(item => item.props.role === 'alert'),
    opens: () => calls.filter((call): call is Extract<Command, { type: 'OpenSpaceRuntime' }> => call.type === 'OpenSpaceRuntime'),
    close: (code: number) => { const open = calls.filter(call => call.type === 'OpenSpaceRuntime').at(-1) as Extract<Command, { type: 'OpenSpaceRuntime' }>; h.event?.('', { type: 'SpaceCoreClosed', space_id: space.id, connection_id: open.connection_id, code }); },
    emit, send,
    get channel() { return url.searchParams.get('channel')!; },
    get child() { return child; }, host,
    storage: saved,
    listenerCount: () => listeners.get('message')?.size ?? 0,
  };
}

beforeEach(() => {
  vi.resetModules(); vi.useFakeTimers();
  h.slots = []; h.cursor = 0; h.effects = []; h.cleanup.clear(); h.request.mockReset(); h.subscriptions = 0;
  h.created = []; h.sockets = []; h.remote = false;
  useStartup.setState({ stage: 'core', done: false, error: null, splash: false });
});
afterEach(async () => {
  roots.splice(0).forEach(root => root.close());
  destroyHost(); destroyHost = () => {};
  await Promise.resolve(); await Promise.resolve();
  try {
    expect(h.event).toBeNull(); expect(h.state).toBeNull(); expect(h.subscriptions).toBe(0);
    expect(vi.getTimerCount()).toBe(0);
  } finally { vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); }
});

describe('Office runtime reconnect lifecycle', () => {
  it('refreshes newly created projects without reopening or replacing the conversation frame', async () => {
    const f = await fixture(); await f.startup;
    const frame = f.frame(), opens = f.opens().length;
    const projects = [...space.projects, { id: 'new', name: 'New repository', repo: null, path: '/new-project' }];
    f.catalog(projects);
    await vi.advanceTimersByTimeAsync(30000); await f.flush();
    expect(f.hostMessages.some(message => message.type === 'history' && JSON.stringify(message.projects) === JSON.stringify(projects))).toBe(true);
    expect(f.opens()).toHaveLength(opens);
    expect(f.frame().props.src).toBe(frame.props.src);
    expect(f.calls.some(call => call.type === 'CloseSpaceRuntime')).toBe(false);
  });
  it('does not abandon a held initial open at15s after context completed', async () => {
    const f = await fixture(true);
    await vi.advanceTimersByTimeAsync(16000);
    expect(f.calls.filter(call => call.type === 'CloseSpaceRuntime')).toHaveLength(0);
    f.releaseOpen(); await f.flush(); await f.startup;
    expect(f.frame().props.hidden).toBe(false);
  });

  it('automatically reopens a ready channel after1006 without reloading its iframe', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const original = f.frame();
    const documentMemory = Object.assign(f.child, { draft: 'Unsent fixture draft' });
    expect(f.frame().props.hidden).toBe(false);
    expect(f.frame().props.src).toBe(original.props.src);
    expect(f.frame().props.ref).toBe(original.props.ref);
    expect(documentMemory.draft).toBe('Unsent fixture draft');
    f.close(1006); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('WebSocket 1006');
    await vi.advanceTimersByTimeAsync(300); await f.flush();
    expect(f.opens()).toHaveLength(2);
    expect(f.opens()[1].connection_id).not.toBe(f.opens()[0].connection_id);
    expect(f.frame().props.hidden).toBe(false);
    expect(f.alert()).toBeUndefined();
    expect(f.alert()).toBeUndefined();
  });

  it('answers a command the computer refuses a phone, and keeps the workspace open', async () => {
    h.remote = true;
    const f = await fixture(); await f.startup; await f.flush();
    const usual = h.request.getMockImplementation()!;
    h.request.mockImplementation(async (command: Command) => {
      if (command.type === 'SpaceCoreSend') throw new Error('Not allowed from the network.');
      return usual(command);
    });
    const refused = f.inner.request({ type: 'ListProviders' }).then(() => 'answered', (error: Error) => error.message);
    await f.flush();
    expect(await refused).toContain('Not allowed');
    expect(f.alert()).toBeUndefined();
    expect(f.frame().props.hidden).toBe(false);
    expect(f.calls.some(call => call.type === 'CloseSpaceRuntime')).toBe(false);
  });

  it('preserves policy close1008 instead of rewriting it as1006', async () => {
    const f = await fixture(); await f.startup;
    f.close(1008); await f.flush();
    expect(f.inner.state).toBe('closed');
    expect(f.sockets[0].readyState).toBe(WebSocket.CLOSED);
    expect(f.hostMessages.find(message => message.type === 'closed')?.code).toBe(1008);
    expect(f.alert()).toBeDefined();
    expect(JSON.stringify(f.alert())).toContain('WebSocket 1008');
  });

  it('does not create endless new sockets after policy close1008', async () => {
    const f = await fixture(); await f.startup;
    f.close(1008); await vi.advanceTimersByTimeAsync(180000); await f.flush();
    expect(f.sockets).toHaveLength(1);
    expect(JSON.stringify(f.alert())).toContain('WebSocket 1008');
  });

  it('surfaces total startup exhaustion at60s despite progress, closes its channel and rejects late completion', async () => {
    const f = await fixture(true);
    await vi.advanceTimersByTimeAsync(30000);
    f.host.postMessage({ h: 'henia.space.v1', space_id: space.id, channel: f.channel, type: 'startup-stage', stage: 'load' });
    await vi.advanceTimersByTimeAsync(29999);
    expect(f.alert()).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('space.loadingTimedOut');
    expect(elements(f.alert()).some(item => item.type === 'button' && item.props.children === 'space.retryConnection')).toBe(true);
    expect(f.calls.filter(call => call.type === 'CloseSpaceRuntime')).toHaveLength(1);
    expect(f.sockets).toHaveLength(1);
    f.releaseOpen(); await f.flush();
    expect(f.frame().props.hidden).toBe(true);
    expect(JSON.stringify(f.alert())).toContain('space.loadingTimedOut');
    await vi.advanceTimersByTimeAsync(120000);
    expect(f.sockets).toHaveLength(1);
  });

  it('keeps actual terminal startup failures visible with manual retry and no autoreopen', async () => {
    const f = await fixture(true);
    failStart('AUTH_FAILURE'); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('AUTH_FAILURE');
    expect(elements(f.alert()).some(item => item.type === 'button' && item.props.children === 'space.retryConnection')).toBe(true);
    await vi.advanceTimersByTimeAsync(180000);
    expect(f.opens()).toHaveLength(1); expect(f.sockets).toHaveLength(1);
  });

  for (const source of ['host', 'core'] as const) for (const phase of ['before-hello', 'ListSessions', 'GetSession'] as const) it(`reloads initial transient ${source} loss during ${phase} into a fresh startup realm`, async () => {
    const f = await fixture(phase === 'before-hello', phase === 'before-hello' ? null : phase);
    const oldFrame = f.frame(), oldChannel = f.channel, oldWindow = f.child;
    const key = `henia.space.${space.id}.henia.workspace`;
    f.storage.set(key, JSON.stringify({ drafts: { 'fixture-session': 'Already saved draft' } }));
    expect(f.startupState().done).toBe(false);
    if (source === 'host') { h.state?.('closed'); h.state?.('open'); }
    else f.close(1006);
    await f.flush();
    expect(f.frame().props.src).not.toBe(oldFrame.props.src);
    expect(f.frame().props.hidden).toBe(true);
    await f.reload(); await f.startup; await f.flush();
    expect(f.child).not.toBe(oldWindow);
    expect(f.channel).not.toBe(oldChannel);
    expect(f.startupState()).toMatchObject({ done: true, error: null });
    expect(f.frame().props.hidden).toBe(false);
    expect(f.storage.get(key)).toContain('Already saved draft');
    const storage = Object.getOwnPropertyDescriptor(f.child, 'localStorage')!.value as Storage;
    expect(storage.getItem('henia.workspace')).toContain('Already saved draft');
    const active = f.opens().at(-1)!.connection_id;
    const before = f.calls.length;
    f.releaseOpen(); f.releaseReplies(); await f.flush();
    expect(f.calls.slice(before).filter((call): call is Extract<Command, { type: 'CloseSpaceRuntime' }> => call.type === 'CloseSpaceRuntime').every(call => call.connection_id !== active)).toBe(true);
    f.emit('message', { source: oldWindow, origin: 'https://fixture.test', data: { h: 'henia.space.v1', space_id: space.id, channel: oldChannel, type: 'startup-failed', error: 'OLD REALM' } } as unknown as MessageEvent);
    expect(f.alert()).toBeUndefined();
    expect(f.startupState()).toMatchObject({ done: true, error: null });
  });

  it('keeps initial policy1008 terminal without reloading the hidden document', async () => {
    const f = await fixture(true);
    const original = f.frame().props.src;
    f.close(1008); await vi.advanceTimersByTimeAsync(180000); await f.flush();
    expect(f.frame().props.src).toBe(original);
    expect(f.sockets).toHaveLength(1); expect(f.opens()).toHaveLength(1);
    expect(JSON.stringify(f.alert())).toContain('WebSocket 1008');
  });

  it('keeps one absolute60s budget across initial automatic reloads', async () => {
    const f = await fixture(true);
    for (let i = 0; i < 2; i++) {
      await vi.advanceTimersByTimeAsync(20000);
      const old = f.frame().props.src;
      h.state?.('closed'); h.state?.('open'); await f.flush();
      expect(f.frame().props.src).not.toBe(old);
      await f.reload(true);
    }
    const last = f.frame().props.src;
    await vi.advanceTimersByTimeAsync(19999); await f.flush();
    expect(f.alert()).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('space.loadingTimedOut');
    expect(JSON.stringify(f.alert())).toContain('space.connectionAgainText');
    await vi.advanceTimersByTimeAsync(4999); await f.flush();
    expect(f.frame().props.src).toBe(last);
    expect(f.opens()).toHaveLength(3);
    // The budget ends one attempt; the next one starts by itself after a pause.
    await vi.advanceTimersByTimeAsync(1); await f.flush();
    expect(f.frame().props.src).not.toBe(last);
  });

  const refuseOpens = (f: Awaited<ReturnType<typeof fixture>>, error: string) => {
    const request = h.request.getMockImplementation()!;
    let refusing = true;
    h.request.mockImplementation((command: Command) => {
      if (refusing && command.type === 'OpenSpaceRuntime') { f.calls.push(command); return Promise.reject(Error(error)); }
      return request(command);
    });
    return () => { refusing = false; };
  };
  const SILENT = 'Unable to determine Office server compatibility. Retry the connection.';

  it('keeps the page while a server that worked is silent, and goes on in it once it answers', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const src = f.frame().props.src;
    const answer = refuseOpens(f, SILENT);
    f.close(1006); await vi.advanceTimersByTimeAsync(20000); await f.flush();
    expect(f.alert()).toBeDefined();
    expect(f.opens().length).toBeGreaterThan(2);
    answer(); await vi.advanceTimersByTimeAsync(20000); await f.flush();
    expect(f.alert()).toBeUndefined();
    expect(f.frame().props).toMatchObject({ src, hidden: false });
  });

  it('tries again by itself with longer pauses until the server answers', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const answer = refuseOpens(f, SILENT);
    f.close(1006); await vi.advanceTimersByTimeAsync(60000); await f.flush();
    for (const pause of [5, 15, 30, 60, 120, 300, 300]) {
      expect(JSON.stringify(f.alert())).toContain('space.connectionAgainText');
      const { src } = f.frame().props;
      await vi.advanceTimersByTimeAsync(pause * 1000 - 1); await f.flush();
      expect(f.frame().props.src).toBe(src);
      await vi.advanceTimersByTimeAsync(1); await f.flush();
      expect(f.frame().props.src).not.toBe(src);
      expect(f.alert()).toBeUndefined();
      await f.reload(); await f.flush();
    }
    answer(); reconnectSpace(space.id); f.frame(); await f.reload(); await f.startup; await f.flush();
    expect(f.alert()).toBeUndefined();
    expect(f.frame().props.hidden).toBe(false);
    // It worked again: the next outage starts from the short pause.
    refuseOpens(f, SILENT);
    f.close(1006); await vi.advanceTimersByTimeAsync(60000); await f.flush();
    const { src } = f.frame().props;
    await vi.advanceTimersByTimeAsync(5000); await f.flush();
    expect(f.frame().props.src).not.toBe(src);
  });

  it('waits for the person when trying again cannot help', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    refuseOpens(f, 'Enter the workspace connection key again.');
    f.close(1006); await vi.advanceTimersByTimeAsync(2000); await f.flush();
    const { src } = f.frame().props, opens = f.opens().length;
    expect(JSON.stringify(f.alert())).toContain('space.connectionFailedText');
    await vi.advanceTimersByTimeAsync(600000); await f.flush();
    expect(f.frame().props.src).toBe(src);
    expect(f.opens()).toHaveLength(opens);
  });

  it('starts a fresh60s budget for a manual Retry after exhaustion', async () => {
    const f = await fixture(true);
    await vi.advanceTimersByTimeAsync(60000); await f.flush();
    expect(f.alert()).toBeDefined();
    reconnectSpace(space.id); f.frame(); await f.reload(true);
    await vi.advanceTimersByTimeAsync(59999); await f.flush();
    expect(f.alert()).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('space.loadingTimedOut');
  });

  it('sends one open while the module restarts and connects again by itself once it is updated', async () => {
    const f = await fixture(true);
    await vi.advanceTimersByTimeAsync(20000); await f.flush();
    expect(f.opens()).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(40000); await f.flush();
    expect(f.alert()).toBeDefined();
    const channel = () => new URL(f.frame().props.src as string).searchParams.get('channel');
    const first = channel();
    const update = (state: 'checking' | 'deferred' | 'updated', space_id = space.id) => h.event!('', { type: 'SpaceRuntimeUpdateChanged', space_id, update: { epoch: 'e', revision: 1, state, target_version: '0.1.65' } } as CoreEvent);
    update('checking'); update('deferred'); update('updated', 'f'.repeat(32));
    expect(channel()).toBe(first);
    update('updated');
    expect(channel()).not.toBe(first);
    expect(f.alert()).toBeUndefined();
  });

  it('says there is no internet at once, stops reloading, and connects again when the network is back', async () => {
    const f = await fixture(true);
    vi.stubGlobal('navigator', { onLine: false });
    f.emit('offline', new Event('offline')); await f.flush();
    expect(f.shown()).toContain('space.offlineTitle');
    expect(f.shown()).not.toContain('space.connectingTitle');
    expect(f.shown()).not.toContain('space.connectionFailedTitle');
    const first = new URL(f.frame().props.src as string).searchParams.get('channel');
    await vi.advanceTimersByTimeAsync(180000); await f.flush();
    expect(new URL(f.frame().props.src as string).searchParams.get('channel')).toBe(first);
    expect(f.shown()).toContain('space.offlineTitle');
    expect(f.opens().length).toBeLessThanOrEqual(1);
    vi.stubGlobal('navigator', { onLine: true });
    f.emit('online', new Event('online')); await f.flush(); await f.flush();
    expect(f.shown()).not.toContain('space.offlineTitle');
    expect(new URL(f.frame().props.src as string).searchParams.get('channel')).not.toBe(first);
  });

  it('shows the offline screen, not a connection error, when the network drops after the workspace worked', async () => {
    const f = await fixture();
    await f.startup; await f.flush();
    expect(f.frame().props.hidden).toBe(false);
    vi.stubGlobal('navigator', { onLine: false });
    f.emit('offline', new Event('offline'));
    h.state?.('closed'); await f.flush();
    expect(f.shown()).toContain('space.offlineTitle');
    expect(f.shown()).not.toContain('space.connectionFailedTitle');
    expect(f.alert()).toBeUndefined();
  });

  it('surfaces repeated transient failures and ends recovery at the first60s deadline', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const request = h.request.getMockImplementation()!;
    h.request.mockImplementation((command: Command) => {
      if (command.type === 'OpenSpaceRuntime') { f.calls.push(command); return Promise.resolve({ type: 'Ok' }); }
      return request(command);
    });
    for (let i = 0; i < 3; i++) {
      f.close(1006); await vi.advanceTimersByTimeAsync(1500); await f.flush();
      expect(f.alert()).toBeDefined();
    }
    expect(f.opens()).toHaveLength(4);
    f.host.postMessage({ h: 'henia.space.v1', space_id: space.id, channel: f.channel, type: 'ready' });
    await vi.advanceTimersByTimeAsync(55500); await f.flush();
    expect(JSON.stringify(f.alert())).toContain('space.loadingTimedOut');
    expect(f.frame().props.hidden).toBe(true);
    await vi.advanceTimersByTimeAsync(180000);
    expect(f.opens()).toHaveLength(4); expect(f.sockets).toHaveLength(4);
  });

  for (const outcome of ['resolve', 'reject'] as const) it(`cleans only the old channel after late open ${outcome}`, async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const request = h.request.getMockImplementation()!;
    let resolve = () => {}, reject = () => {};
    let heldId = '';
    h.request.mockImplementation((command: Command) => {
      if (command.type === 'OpenSpaceRuntime' && !heldId) {
        f.calls.push(command);
        heldId = command.connection_id;
        return new Promise((yes, no) => { resolve = () => yes({ type: 'Ok' }); reject = () => no(Error('Late old failure')); });
      }
      return request(command);
    });
    h.state?.('closed'); h.state?.('open'); await vi.advanceTimersByTimeAsync(300);
    h.state?.('closed'); h.state?.('open'); await vi.advanceTimersByTimeAsync(600); await f.flush();
    expect(f.opens()).toHaveLength(3);
    const active = f.opens()[2].connection_id;
    expect(active).not.toBe(heldId);
    const before = f.calls.length;
    if (outcome === 'resolve') resolve(); else reject();
    await f.flush();
    const cleaned = f.calls.slice(before).filter((call): call is Extract<Command, { type: 'CloseSpaceRuntime' }> => call.type === 'CloseSpaceRuntime');
    expect(cleaned.map(call => call.connection_id)).toEqual([heldId]);
    expect(f.frame().props.hidden).toBe(false); expect(f.alert()).toBeUndefined();
  });

  it('ignores old connection replies after host recovery opened a new socket', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    const old = f.opens()[0].connection_id;
    h.state?.('closed'); h.state?.('open');
    await vi.advanceTimersByTimeAsync(300); await f.flush();
    expect(f.opens()).toHaveLength(2);
    expect(f.inner.state).toBe('open');
    f.send(old, { kind: 'hello', protocol_version: 999 });
    h.event?.('', { type: 'SpaceCoreClosed', space_id: space.id, connection_id: old, code: 1008 });
    await f.flush();
    expect(f.inner.state).toBe('open');
    expect(f.frame().props.hidden).toBe(false);
    expect(f.alert()).toBeUndefined();
  });

  it('rejects old channel startup messages after manual retry and cleans the host subscriptions', async () => {
    const f = await fixture(); await f.startup; await f.flush();
    reconnectSpace(space.id); f.frame();
    f.emit('message', { source: f.child, origin: 'https://fixture.test', data: { h: 'henia.space.v1', space_id: space.id, channel: f.channel, type: 'startup-failed', error: 'STALE' } } as unknown as MessageEvent);
    expect(f.alert()).toBeUndefined();
    roots.splice(0).forEach(root => root.close()); destroyHost();
    expect(h.event).toBeNull(); expect(h.state).toBeNull(); expect(h.subscriptions).toBe(0);
    expect(f.listenerCount()).toBe(1); // Единственный module-level history listener живёт до unload документа.
    expect(vi.getTimerCount()).toBe(0);
  });
});
