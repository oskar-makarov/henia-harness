// The phone's reconnects: slow while the computer is offline, at once when the page returns.
import { afterEach, describe, expect, it, vi } from 'vitest';
import { WsTransport, type SocketLike } from '../transport/ws';
import { CLOSE, offlineDelay, phoneRetry } from './client';

/** A socket that only closes, with the given code, as the relay does for an offline computer. */
function closingSocket(code: number, made: number[]) {
  return (): SocketLike => {
    made.push(Date.now());
    const s: SocketLike = { readyState: 0, send: () => undefined, close: () => undefined, onmessage: null, onclose: null };
    queueMicrotask(() => s.onclose?.({ code } as CloseEvent));
    return s;
  };
}

afterEach(() => vi.useRealTimers());

describe('reconnecting from the phone', () => {
  it('replaces an apparently open socket after returning from suspension', () => {
    vi.useFakeTimers();
    const sockets: SocketLike[] = [];
    const create = () => { const socket: SocketLike = { readyState: 1, send: vi.fn(), close: vi.fn(), onmessage: null, onclose: null }; sockets.push(socket); return socket; };
    const transport = new WsTransport('', create);
    sockets[0].onmessage?.(new MessageEvent('message', { data: JSON.stringify({ kind: 'hello', protocol_version: 1, core_version: 'test' }) }));
    expect(transport.state).toBe('open');
    transport.reconnectNow(true);
    expect(sockets[0].close).toHaveBeenCalledOnce();
    expect(sockets).toHaveLength(2);
    expect(transport.state).toBe('connecting');
    sockets[0].onmessage?.(new MessageEvent('message', { data: JSON.stringify({ kind: 'hello', protocol_version: 1, core_version: 'stale' }) }));
    expect(transport.state).toBe('connecting');
    transport.close();
    transport.reconnectNow(true);
    expect(sockets).toHaveLength(2);
  });

  it('abandons a connection that never sends the core hello', async () => {
    vi.useFakeTimers();
    const socket: SocketLike = { readyState: 0, send: vi.fn(), close: vi.fn(), onmessage: null, onclose: null };
    const transport = new WsTransport('', () => socket);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(socket.close).toHaveBeenCalledOnce();
    transport.close();
  });
  it('waits 5 s, 10 s, 20 s and so on up to a minute, with jitter', () => {
    const mid = () => 0.5;
    expect([0, 1, 2, 3, 4, 5, 20].map((a) => offlineDelay(a, mid))).toEqual([5_000, 10_000, 20_000, 40_000, 60_000, 60_000, 60_000]);
    expect(offlineDelay(0, () => 0)).toBe(3_750);
    expect(offlineDelay(4, () => 1)).toBe(75_000);
  });

  it('stops for good after removal, and keeps the short pause for other drops', () => {
    expect(phoneRetry(CLOSE.revoked, 0)).toBe(false);
    expect(typeof phoneRetry(CLOSE.unauthorized, 3)).toBe('number');
    expect(phoneRetry(1006, 0)).toBe(true);
    expect(typeof phoneRetry(CLOSE.offline, 0)).toBe('number');
  });

  it('backs off while the computer is offline and tries at once when asked', async () => {
    vi.useFakeTimers();
    vi.spyOn(Math, 'random').mockReturnValue(0.5);
    const made: number[] = [];
    const t = new WsTransport('', closingSocket(CLOSE.offline, made), phoneRetry);
    await vi.advanceTimersByTimeAsync(0);
    expect(made).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(4_999);
    expect(made).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(made).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(9_999);
    expect(made).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(1);
    expect(made).toHaveLength(3);
    // The page came back: no waiting out the 20 s.
    t.reconnectNow();
    await vi.advanceTimersByTimeAsync(0);
    expect(made).toHaveLength(4);
    // Over a minute of a phone left open: few tries, far from the relay's limit.
    made.length = 0;
    await vi.advanceTimersByTimeAsync(10 * 60_000);
    expect(made.length).toBeLessThanOrEqual(12);
    t.close();
    vi.restoreAllMocks();
  });
});
