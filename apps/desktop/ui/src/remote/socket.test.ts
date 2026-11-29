import { afterEach, describe, expect, it, vi } from 'vitest';
import { CLOSE, SecureSocket, type Paired } from './client';
import type { KeyPair } from './noise';

vi.mock('./noise', async (original) => ({
  ...await original<typeof import('./noise')>(),
  Initiator: { create: async () => ({ writeMessage1: async () => new Uint8Array(1), readMessage2: async () => ({ transport: { encrypt: async (b: Uint8Array) => b, decrypt: vi.fn() } }) }) },
}));

class Socket {
  static OPEN = 1;
  static CONNECTING = 0;
  static CLOSED = 3;
  static all: Socket[] = [];
  readyState = 1;
  binaryType = '';
  onopen: (() => void) | null = null;
  onmessage: ((e: {data: unknown}) => void) | null = null;
  onclose: ((e: {code: number; reason: string}) => void) | null = null;
  answerPings = true;
  send = vi.fn((data: unknown) => { if (data === 'ping' && this.answerPings) this.onmessage?.({data:'pong'}); });
  close = vi.fn(() => { this.readyState = 3; this.onclose?.({code:1000,reason:''}); });
  constructor() { Socket.all.push(this); }
}

const paired: Paired = { relay:'https://relay.example', computerId:'computer', computerKey:new Uint8Array(32), deviceId:'device', token:'test' };
afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); Socket.all = []; });

describe('phone socket recovery', () => {
  it('ends a stalled handshake as a retryable timeout, without revoking the pairing', async () => {
    vi.useFakeTimers(); vi.stubGlobal('WebSocket', Socket);
    const ended = vi.fn();
    new SecureSocket(paired, {} as KeyPair, ended);
    await vi.advanceTimersByTimeAsync(15_000);
    expect(ended).toHaveBeenCalledExactlyOnceWith(CLOSE.timeout);
    expect(Socket.all[0].close).toHaveBeenCalledOnce();
  });

  it('keeps a responding relay alive and replaces a silent connection', async () => {
    vi.useFakeTimers(); vi.stubGlobal('WebSocket', Socket);
    const ended = vi.fn();
    const secure = new SecureSocket(paired, {} as KeyPair, ended);
    const raw = Socket.all[0]; raw.onmessage?.({data:new ArrayBuffer(1)});
    await vi.advanceTimersByTimeAsync(0);
    expect(secure.readyState).toBe(1);
    await vi.advanceTimersByTimeAsync(90_000);
    expect(ended).not.toHaveBeenCalled();
    expect(raw.send).toHaveBeenCalledWith('ping');
    raw.answerPings = false;
    await vi.advanceTimersByTimeAsync(60_000);
    expect(ended).toHaveBeenCalledExactlyOnceWith(CLOSE.timeout);
  });
});
