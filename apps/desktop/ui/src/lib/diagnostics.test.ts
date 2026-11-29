import { afterEach, beforeEach, expect, it, vi } from 'vitest';
const sink = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: sink.invoke }));
let dispose = () => {};
const releases: (() => void)[] = [];
const space = 'f'.repeat(32), channel = '01234567-0123-0123-0123-012345678901';
const entry = { area: 'transport', action: 'request', phase: 'begin', operation: 'session_list' } as const;

beforeEach(() => {
  vi.resetModules(); vi.useFakeTimers(); sink.invoke.mockReset().mockResolvedValue(undefined);
  const own: { parent?: unknown; __TAURI_INTERNALS__: object } = { __TAURI_INTERNALS__: {} }; own.parent = own;
  vi.stubGlobal('window', own); vi.stubGlobal('parent', own);
  vi.stubGlobal('location', { search: '', origin: 'https://fixture.test' });
  vi.stubGlobal('document', { addEventListener: vi.fn(), removeEventListener: vi.fn() });
  vi.stubGlobal('addEventListener', vi.fn()); vi.stubGlobal('removeEventListener', vi.fn());
  vi.stubGlobal('fetch', vi.fn(() => { throw Error('Diagnostics must not use network'); }));
});
afterEach(async () => {
  releases.splice(0).forEach(release => release()); await Promise.resolve();
  dispose(); dispose = () => {};
  try { expect(vi.getTimerCount()).toBe(0); } finally { vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals(); }
});
async function reporter() {
  const module = await import('./diagnostics'); dispose = module.installDiagnostics();
  await vi.advanceTimersByTimeAsync(0); sink.invoke.mockClear(); return module;
}

it('rejects unknown payload fields, invalid IDs, enums and numeric ranges before the native boundary', async () => {
  const d = await reporter();
  for (const value of [
    { ...entry, message: 'private message and sk-test-key' },
    { ...entry, args: { token: 'private-token' } },
    { ...entry, channel: 'https://private.invalid/?token=secret' },
    { ...entry, action: 'private-text' }, { ...entry, elapsed_ms: -1 },
    { ...entry, bytes: 50331649 }, { ...entry, request_id: 1.5 },
  ]) { expect(d.validDiagnosticEntry(value)).toBe(false); d.recordDiagnostic(value as never); }
  await vi.advanceTimersByTimeAsync(0);
  expect(sink.invoke).not.toHaveBeenCalled(); expect(fetch).not.toHaveBeenCalled();
  expect(d.diagnosticCode(Error('timeout with Bearer private-token at /private/path'))).toBe('timeout');
});

it('bounds the queue and each batch while a native sink is held, and reports overload', async () => {
  const d = await reporter(); let release!: () => void;
  sink.invoke.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; })); releases.push(() => release());
  for (let i = 0; i < 1000; i++) d.recordDiagnostic({ ...entry, request_id: i });
  await vi.advanceTimersByTimeAsync(0);
  expect(sink.invoke).toHaveBeenCalledTimes(1);
  expect(sink.invoke.mock.calls[0][0]).toBe('record_diagnostics');
  const first = sink.invoke.mock.calls[0][1].entries;
  expect(first).toHaveLength(32); expect(first[0].dropped).toBe(744);
  release(); for (let i = 0; i < 10; i++) await vi.advanceTimersByTimeAsync(1);
  expect(sink.invoke.mock.calls.flatMap(([, args]) => args.entries)).toHaveLength(256);
  expect(sink.invoke.mock.calls.every(([, args]) => args.entries.length <= 32)).toBe(true);
  expect(fetch).not.toHaveBeenCalled();
});

it('does not replay a timed out diagnostic batch or hold a real protocol reply behind its sink', async () => {
  const d = await reporter(); let release!: () => void;
  sink.invoke.mockImplementationOnce(() => new Promise<void>(resolve => { release = resolve; })); releases.push(() => release());
  d.recordDiagnostic(entry); await vi.advanceTimersByTimeAsync(0);
  const { WsTransport } = await import('../transport/ws');
  const socket = { readyState: 1, onmessage: null as null | ((e: MessageEvent) => void), onclose: null as null | ((e: CloseEvent) => void), send: vi.fn(), close() { this.onclose?.({ code: 1000 } as CloseEvent); } };
  const transport = new WsTransport('', () => socket);
  try {
    socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify({ kind: 'hello', protocol_version: 1 }) }));
    const reply = transport.request({ type: 'ListSessions' });
    const request = JSON.parse(socket.send.mock.calls[0][0]);
    socket.onmessage?.(new MessageEvent('message', { data: JSON.stringify({ kind: 'response', id: request.id, result: { type: 'Sessions', sessions: [] }, error: null }) }));
    await expect(reply).resolves.toEqual({ type: 'Sessions', sessions: [] });
    expect(sink.invoke).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(2001); await vi.advanceTimersByTimeAsync(10000);
    expect(sink.invoke).toHaveBeenCalledTimes(1);
  } finally { transport.close(); release(); }
});

it('has no outbound diagnostic sink in an ordinary or remote web page', async () => {
  const postMessage = vi.fn(), own = { parent: null as unknown }; own.parent = own;
  vi.stubGlobal('window', own); vi.stubGlobal('parent', { postMessage });
  const d = await import('./diagnostics'); dispose = d.installDiagnostics();
  d.recordDiagnostic(entry); await vi.advanceTimersByTimeAsync(5000);
  expect(sink.invoke).not.toHaveBeenCalled(); expect(postMessage).not.toHaveBeenCalled(); expect(fetch).not.toHaveBeenCalled();
});

it('relays embedded metadata only to its native parent without a core request', async () => {
  const postMessage = vi.fn(), host = { __TAURI_INTERNALS__: {}, postMessage };
  vi.stubGlobal('window', { parent: host }); vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { search: `?space=${space}&channel=${channel}`, origin: 'https://fixture.test' });
  const d = await import('./diagnostics'); dispose = d.installDiagnostics();
  d.recordDiagnostic(entry); await vi.advanceTimersByTimeAsync(0);
  expect(sink.invoke).not.toHaveBeenCalled(); expect(fetch).not.toHaveBeenCalled();
  const [packet, origin] = postMessage.mock.calls[0];
  expect(origin).toBe('https://fixture.test'); expect(packet.h).toBe('henia.space.v1');
  expect(packet.type).toBe('diagnostics'); expect(packet.channel).toBe(channel); expect(packet.space_id).toBe(space);
  expect(packet.entries.every(d.validDiagnosticEntry)).toBe(true);
});

it('validates the whole iframe batch and binds it to the host-owned channel', async () => {
  const d = await reporter();
  expect(d.relayOfficeDiagnostics([entry, { ...entry, token: 'must-not-write' }], space, channel)).toBe(false);
  expect(d.relayOfficeDiagnostics(Array(33).fill(entry), space, channel)).toBe(false);
  await vi.advanceTimersByTimeAsync(0); expect(sink.invoke).not.toHaveBeenCalled();
  expect(d.relayOfficeDiagnostics([entry], space, channel)).toBe(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(sink.invoke.mock.calls[0][1].entries).toEqual([{ ...entry, scope: 'office', space_id: space, channel }]);
});
