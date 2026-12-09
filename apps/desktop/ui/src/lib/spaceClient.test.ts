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

it('spaceEdit asks the host once, wants scope 2 and reports host errors without the text', async () => {
  vi.resetModules(); vi.useFakeTimers();
  const listeners = new Set<(event: unknown) => void>();
  const host = { postMessage: vi.fn() };
  const space = '0123456789abcdef0123456789abcdef', channel = '01234567-0123-0123-0123-012345678901';
  vi.stubGlobal('window', { parent: host }); vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { origin: 'https://fixture.test', search: `?space=${space}&channel=${channel}` });
  vi.stubGlobal('addEventListener', (_: string, listener: (event: unknown) => void) => listeners.add(listener));
  vi.stubGlobal('removeEventListener', (_: string, listener: (event: unknown) => void) => listeners.delete(listener));
  const { spaceEdit } = await import('./spaceClient');
  const answer = (value: Record<string, unknown>, source: unknown = host) => {
    const id = host.postMessage.mock.calls.at(-1)![0].id;
    for (const listener of [...listeners]) listener({ source, origin: 'https://fixture.test', data: { h: 'henia.space.v1', space_id: space, channel, type: 'edit', id, ...value } });
  };

  const base = listeners.size;
  const saving = spaceEdit('/srv/app', { action: 'write', path: '.env', data: 'TOKEN=abc', expectedHash: 'a'.repeat(64) });
  expect(host.postMessage.mock.calls.at(-1)![0]).toMatchObject({ type: 'edit', project: '/srv/app', action: 'write', path: '.env', data: 'TOKEN=abc', expected_hash: 'a'.repeat(64), create: false });
  answer({ result: { scope: 2, hash: 'b'.repeat(64) } }, {});
  expect(listeners.size).toBe(base + 1);
  answer({ result: { scope: 2, hash: 'b'.repeat(64) } });
  await expect(saving).resolves.toMatchObject({ hash: 'b'.repeat(64) });
  expect(listeners.size).toBe(base);

  const old = spaceEdit('/srv/app', { action: 'read', path: 'a.txt' });
  answer({ result: { scope: 1, data: 'x' } });
  await expect(old).rejects.toThrow('Update the Office Python bridge');

  const stale = spaceEdit('/srv/app', { action: 'write', path: 'a.txt', data: 'new text', expectedHash: 'c'.repeat(64) });
  answer({ error: 'file changed on disk: read it again before saving' });
  await expect(stale).rejects.toThrow('read it again');

  const silent = spaceEdit('/srv/app', { action: 'list', path: '' });
  const failed = expect(silent).rejects.toThrow('did not answer');
  await vi.advanceTimersByTimeAsync(30000);
  await failed;
  expect(listeners.size).toBe(base); expect(vi.getTimerCount()).toBe(0);
});
