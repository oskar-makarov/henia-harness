import { afterEach, expect, it, vi } from 'vitest';
import { scopedStorage } from './spaceClient';

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.resetModules(); });

it('propagates actual SpaceSocket close codes and removes its own retry/listener', async () => {
  vi.resetModules(); vi.useFakeTimers();
  const listeners = new Set<(event: unknown) => void>();
  const host = { postMessage: vi.fn() };
  const space = '0123456789abcdef0123456789abcdef', channel = '01234567-0123-0123-0123-012345678901';
  vi.stubGlobal('window', { parent: host }); vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { origin: 'https://fixture.test', search: `?space=${space}&channel=${channel}` });
  vi.stubGlobal('addEventListener', (_: string, listener: (event: unknown) => void) => listeners.add(listener));
  vi.stubGlobal('removeEventListener', (_: string, listener: (event: unknown) => void) => listeners.delete(listener));
  vi.stubGlobal('CloseEvent', class extends Event { code: number; constructor(type: string, init: { code: number }) { super(type); this.code = init.code; } });
  const { SpaceSocket } = await import('./spaceClient');
  for (const code of [1006, 1008]) {
    const socket = new SpaceSocket(); const close = vi.fn(); socket.onclose = close;
    const id = host.postMessage.mock.calls.at(-1)![0].connection_id;
    const data = { h: 'henia.space.v1', space_id: space, channel, type: 'closed', connection_id: id, code };
    for (const listener of listeners) listener({ source: {}, origin: 'https://fixture.test', data });
    expect(close).not.toHaveBeenCalled();
    for (const listener of [...listeners]) listener({ source: host, origin: 'https://fixture.test', data });
    expect(close.mock.calls[0][0].code).toBe(code);
    expect(listeners.size).toBe(1);
    expect(vi.getTimerCount()).toBe(0);
  }
  const socket = new SpaceSocket(); const close = vi.fn(); socket.onclose = close;
  await vi.advanceTimersByTimeAsync(1000);
  socket.close();
  expect(close.mock.calls[0][0].code).toBe(1000);
  expect(host.postMessage.mock.calls.at(-1)![0].type).toBe('close');
  expect(listeners.size).toBe(1); expect(vi.getTimerCount()).toBe(0);
});

it('keeps office UI state separate from local state and other office connections', () => {
  const map = new Map<string, string>([['henia.projects', 'local']]);
  const backing: Storage = { get length() { return map.size; }, key: (i) => [...map.keys()][i] ?? null, getItem: (k) => map.get(k) ?? null, setItem: (k, v) => { map.set(k, v); }, removeItem: (k) => { map.delete(k); }, clear: () => map.clear() };
  const a = scopedStorage(backing, 'office-a.'), b = scopedStorage(backing, 'office-b.');
  a.setItem('henia.projects', 'alpha'); b.setItem('henia.projects', 'beta');
  expect(a.getItem('henia.projects')).toBe('alpha');
  expect(a.length).toBe(1); expect(a.key(0)).toBe('henia.projects'); expect(a.key(1)).toBeNull();
  a.clear();
  expect(a.length).toBe(0); expect(b.getItem('henia.projects')).toBe('beta'); expect(backing.getItem('henia.projects')).toBe('local');
});

it('keeps the fold of the session list in step between the shell and the Office page', async () => {
  vi.resetModules();
  const listeners = new Set<(event: unknown) => void>();
  const host = { postMessage: vi.fn() };
  const space = '0123456789abcdef0123456789abcdef', channel = '01234567-0123-0123-0123-012345678901';
  vi.stubGlobal('window', { parent: host }); vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { origin: 'https://fixture.test', search: `?space=${space}&channel=${channel}` });
  vi.stubGlobal('addEventListener', (_: string, listener: (event: unknown) => void) => listeners.add(listener));
  vi.stubGlobal('removeEventListener', (_: string, listener: (event: unknown) => void) => listeners.delete(listener));
  const { syncSpaceSidebar } = await import('./spaceClient');
  let off = false;
  const watchers = new Set<(value: boolean) => void>();
  const store = {
    get: () => off,
    set: (value: boolean) => { off = value; watchers.forEach((w) => w(value)); },
    subscribe: (w: (value: boolean) => void) => { watchers.add(w); return () => watchers.delete(w); },
  };
  const stop = syncSpaceSidebar(store)!;
  const fromShell = (value: boolean) => { for (const l of [...listeners]) l({ source: host, origin: 'https://fixture.test', data: { h: 'henia.space.v1', space_id: space, channel, type: 'sidebar', off: value } }); };
  fromShell(true);
  expect(off).toBe(true);
  expect(host.postMessage).not.toHaveBeenCalled();
  store.set(false);
  expect(host.postMessage.mock.calls.at(-1)![0]).toMatchObject({ type: 'sidebar', off: false });
  host.postMessage.mockClear();
  store.set(false);
  expect(host.postMessage).not.toHaveBeenCalled();
  stop();
  expect(watchers.size).toBe(0);
});
