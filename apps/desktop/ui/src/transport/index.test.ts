import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const io = vi.hoisted(() => ({
  invoke: vi.fn(),
  request: vi.fn(),
  subscribe: vi.fn(() => () => undefined),
  onState: vi.fn(() => () => undefined),
}));
vi.mock('@tauri-apps/api/core', () => ({ invoke: io.invoke }));
vi.mock('../lib/spaceClient', () => ({ spaceClient: null, SpaceSocket: vi.fn() }));
vi.mock('../lib/startup', () => ({ failStart: vi.fn(), reach: vi.fn(), moving: vi.fn(), dataMissing: vi.fn() }));
vi.mock('./ws', () => ({ WsTransport: class {
  request = io.request;
  subscribe = io.subscribe;
  onState = io.onState;
} }));

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}
let startup: ReturnType<typeof deferred<{ stage: string; endpoint: string; error: null }>>;
const connected = () => startup.resolve({ stage: 'connect', endpoint: 'ws://fixture.invalid', error: null });

beforeEach(() => {
  vi.resetModules();
  vi.useFakeTimers();
  vi.stubGlobal('window', { __TAURI_INTERNALS__: {} });
  vi.stubGlobal('location', { search: '' });
  vi.stubEnv('MODE', 'test');
  vi.stubEnv('VITE_TRANSPORT', '');
  startup = deferred();
  io.invoke.mockReset().mockImplementation((name: string) =>
    name === 'startup_status' ? startup.promise : Promise.resolve('ws://fixture.invalid'));
  io.request.mockReset().mockResolvedValue({ type: 'Sessions', sessions: [] });
  io.subscribe.mockClear();
  io.onState.mockClear();
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
});

it('holds the actual module request until desktop transport selection completes', async () => {
  const { transport, transportMode } = await import('./index');
  const pending = transport.request({ type: 'ListSessions' });
  await vi.advanceTimersByTimeAsync(0);
  expect(io.request).not.toHaveBeenCalled();
  connected();
  await expect(transportMode).resolves.toBe('app');
  await expect(pending).resolves.toEqual({ type: 'Sessions', sessions: [] });
  expect(io.request).toHaveBeenCalledTimes(1);
});

it('rejects an already aborted request without waiting for ready or dispatching it', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  controller.abort();
  await expect(transport.request({ type: 'ListSessions' }, { signal: controller.signal }))
    .rejects.toMatchObject({ name: 'AbortError' });
  connected(); await transportMode;
  expect(io.request).not.toHaveBeenCalled();
});

it('aborts while ready is held and never dispatches the cancelled attachment on late ready', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = vi.spyOn(controller.signal, 'removeEventListener');
  let result: { name: string } | null = null;
  const pending = transport.request({ type: 'SaveAttachment', session_id: 'own', name: 'fixture.txt', data: 'YQ==' },
    { signal: controller.signal, timeoutMs: 100 }).then(() => { result = { name: 'fulfilled' }; }, (error: Error) => { result = { name: error.name }; });
  controller.abort();
  await vi.advanceTimersByTimeAsync(0);
  const beforeReady = result;
  connected(); await transportMode; await pending;
  console.info('READY_REPRO', JSON.stringify({ case: 'abort', beforeReady, lateDispatches: io.request.mock.calls.map(([c]) => c.type) }));
  expect(beforeReady).toEqual({ name: 'AbortError' });
  expect(io.request).not.toHaveBeenCalled();
  expect(remove).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it('times out while ready is held and never dispatches the expired command on late ready', async () => {
  const { transport, transportMode } = await import('./index');
  let result: { name: string } | null = null;
  const pending = transport.request({ type: 'ListSessions' }, { timeoutMs: 40 })
    .then(() => { result = { name: 'fulfilled' }; }, (error: Error) => { result = { name: error.name }; });
  await vi.advanceTimersByTimeAsync(40);
  const beforeReady = result;
  connected(); await transportMode; await pending;
  console.info('READY_REPRO', JSON.stringify({ case: 'timeout', beforeReady, lateDispatches: io.request.mock.calls.map(([c]) => c.type) }));
  expect(beforeReady).toEqual({ name: 'Error' });
  expect(io.request).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('passes only the remaining whole-request budget and releases guards at handoff', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = vi.spyOn(controller.signal, 'removeEventListener');
  const pending = transport.request({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 100 });
  await vi.advanceTimersByTimeAsync(30);
  connected(); await transportMode; await pending;
  expect(io.request).toHaveBeenCalledWith({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 70 });
  expect(remove).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it('rechecks abort between ready cleanup and actual inner handoff', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = controller.signal.removeEventListener.bind(controller.signal);
  vi.spyOn(controller.signal, 'removeEventListener').mockImplementation((...args) => {
    remove(...args);
    controller.abort();
  });
  const pending = transport.request({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 100 });
  const rejected = expect(pending).rejects.toMatchObject({ name: 'AbortError' });
  connected(); await transportMode; await rejected;
  expect(io.request).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('cleans readiness guards when connection selection rejects', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = vi.spyOn(controller.signal, 'removeEventListener');
  const failure = Error('fixture startup failed');
  const modeRejected = expect(transportMode).rejects.toBe(failure);
  const rejected = expect(transport.request({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 100 })).rejects.toBe(failure);
  startup.reject(failure);
  await modeRejected; await rejected;
  expect(io.request).not.toHaveBeenCalled();
  expect(remove).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it('rechecks the whole deadline when the budget expires during ready handoff', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = controller.signal.removeEventListener.bind(controller.signal);
  vi.spyOn(controller.signal, 'removeEventListener').mockImplementation((...args) => {
    remove(...args);
    vi.advanceTimersByTime(100);
  });
  const pending = transport.request({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 100 });
  const rejected = expect(pending).rejects.toThrow('acknowledge');
  connected(); await transportMode; await rejected;
  expect(io.request).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('expires only one waiter without cancelling shared connection selection', async () => {
  const { transport, transportMode } = await import('./index');
  const expired = expect(transport.request({ type: 'ListSessions' }, { timeoutMs: 20 })).rejects.toThrow('acknowledge');
  const survivor = transport.request({ type: 'ListProviders' }, { timeoutMs: 100 });
  await vi.advanceTimersByTimeAsync(20); await expired;
  connected(); await transportMode; await survivor;
  expect(io.request).toHaveBeenCalledExactlyOnceWith({ type: 'ListProviders' }, { timeoutMs: 80 });
  expect(vi.getTimerCount()).toBe(0);
});

it('propagates inner rejection after releasing readiness guards', async () => {
  const { transport, transportMode } = await import('./index');
  const controller = new AbortController();
  const remove = vi.spyOn(controller.signal, 'removeEventListener');
  const failure = Error('fixture inner failed');
  io.request.mockRejectedValueOnce(failure);
  const pending = transport.request({ type: 'ListSessions' }, { signal: controller.signal, timeoutMs: 100 });
  const rejected = expect(pending).rejects.toBe(failure);
  connected(); await transportMode; await rejected;
  expect(remove).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it('preserves undefined and zero timeout without installing a default deadline', async () => {
  const { transport, transportMode } = await import('./index');
  const first = transport.request({ type: 'ListSessions' });
  const second = transport.request({ type: 'ListProviders' }, { timeoutMs: 0 });
  await vi.advanceTimersByTimeAsync(10_000);
  expect(vi.getTimerCount()).toBe(0);
  expect(io.request).not.toHaveBeenCalled();
  connected(); await transportMode; await Promise.all([first, second]);
  expect(io.request).toHaveBeenNthCalledWith(1, { type: 'ListSessions' }, undefined);
  expect(io.request).toHaveBeenNthCalledWith(2, { type: 'ListProviders' }, { timeoutMs: 0 });
});

it('dispatches independent connected commands without waiting for an earlier answer', async () => {
  const { transport, transportMode } = await import('./index');
  connected(); await transportMode;
  const held = deferred<{ type: 'Sessions'; sessions: [] }>();
  io.request.mockImplementationOnce(() => held.promise).mockResolvedValueOnce({ type: 'Providers', providers: [] });
  const first = transport.request({ type: 'ListSessions' });
  const second = transport.request({ type: 'ListProviders' });
  await expect(second).resolves.toEqual({ type: 'Providers', providers: [] });
  expect(io.request).toHaveBeenCalledTimes(2);
  held.resolve({ type: 'Sessions', sessions: [] }); await first;
});
