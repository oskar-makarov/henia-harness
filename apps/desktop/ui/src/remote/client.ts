// The phone's connection to the computer through the relay (docs/remote.md): pairing from
// the QR link, and a socket that looks like a WebSocket to WsTransport but carries the JSON
// protocol inside Noise. Works in the browser and in Node (the end-to-end test).
import { concat, Initiator, NOISE_IK, NOISE_PAIR, type KeyPair, type Transport } from './noise';

/** What the QR code (the part after `#pair=`) gives the phone. */
export interface PairLink {
  /** Where the relay and this app are, such as https://app.henia.site. */
  relay: string;
  computerId: string;
  computerKey: Uint8Array;
  secret: Uint8Array;
}

/** What the phone keeps after pairing, next to its own key. */
export interface Paired {
  relay: string;
  computerId: string;
  computerKey: Uint8Array;
  deviceId: string;
  token: string;
}

/** Reuse saved credentials only for the exact computer named by the opened pairing link. */
export function reusePaired(saved: Paired | undefined, link: PairLink): saved is Paired {
  return !!saved && saved.relay === link.relay && saved.computerId === link.computerId &&
    saved.computerKey.length === link.computerKey.length && saved.computerKey.every((byte, i) => byte === link.computerKey[i]);
}

/** Close codes of the relay (infra/remote-relay). */
export const CLOSE = { unauthorized: 4401, revoked: 4403, offline: 4404, timeout: 4408, tooMany: 4429 };
/** After these the phone must pair again. */
export const FORGOTTEN = new Set([CLOSE.revoked]);

/**
 * How long to wait before the next try while the computer is offline: 5 s, 10 s, 20 s and
 * so on up to a minute, each with a quarter of jitter so phones do not come back together.
 */
export function offlineDelay(attempt: number, random = Math.random): number {
  const base = Math.min(5_000 * 2 ** Math.min(attempt, 10), 60_000);
  return Math.round(base * (0.75 + random() * 0.5));
}

/** The phone's reconnect rule for WsTransport: never after removal, slowly while offline. */
export function phoneRetry(code: number, attempt: number): boolean | number {
  if (code === CLOSE.revoked) return false;
  if (code === CLOSE.unauthorized || code === CLOSE.offline || code === CLOSE.tooMany) return offlineDelay(attempt);
  return true;
}

const CHUNK = 65000;
const MAX_MESSAGE = 16 * 1024 * 1024;

export const toB64url = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
export function fromB64url(text: string): Uint8Array {
  const raw = atob(text.replace(/-/g, '+').replace(/_/g, '/'));
  return Uint8Array.from(raw, (c) => c.charCodeAt(0));
}

/** Reads `<relay>/#pair=1.<computer id>.<computer key>.<secret>`; `null` when it is not one. */
export function parsePairLink(link: string): PairLink | null {
  try {
    const url = new URL(link);
    const m = url.hash.match(/^#pair=1\.([A-Za-z0-9_-]{22})\.([A-Za-z0-9_-]{43})\.([A-Za-z0-9_-]{43})$/);
    if (!m) return null;
    return { relay: url.origin, computerId: m[1], computerKey: fromB64url(m[2]), secret: fromB64url(m[3]) };
  } catch {
    return null;
  }
}

/** What the relay sees of the pairing secret. */
export async function pairingTag(secret: Uint8Array): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', concat(new TextEncoder().encode('henia-pair-tag'), secret).slice().buffer);
  return toB64url(new Uint8Array(digest));
}

const wsBase = (relay: string) => relay.replace(/^http/, 'ws').replace(/\/$/, '');

type Frame = { text: string } | { bytes: Uint8Array };

/** A WebSocket to the relay, with frames as a queue. */
function relaySocket(url: string) {
  const ws = new WebSocket(url);
  ws.binaryType = 'arraybuffer';
  const frames: Frame[] = [];
  let wake: (() => void) | null = null;
  let closed: { code: number; reason: string } | null = null;
  ws.onmessage = (e) => {
    frames.push(typeof e.data === 'string' ? { text: e.data } : { bytes: new Uint8Array(e.data as ArrayBuffer) });
    wake?.();
  };
  ws.onclose = (e) => {
    closed = { code: e.code, reason: e.reason };
    wake?.();
  };
  const opened = new Promise<void>((resolve, reject) => {
    ws.onopen = () => resolve();
    ws.onerror = () => reject(new Error('Cannot reach the relay.'));
  });
  return {
    ws,
    opened,
    async next(): Promise<Frame> {
      while (!frames.length) {
        if (closed) throw new RelayClosed(closed.code, closed.reason);
        await new Promise<void>((r) => (wake = r));
      }
      return frames.shift()!;
    },
  };
}

export class RelayClosed extends Error {
  constructor(
    public code: number,
    reason: string,
  ) {
    super(reason || `The relay closed the connection (${code}).`);
  }
}

/** Pairs this phone: proves it saw the QR code and gets its device id and relay token. */
export async function pair(link: PairLink, device: KeyPair, name: string): Promise<Paired> {
  const socket = relaySocket(`${wsBase(link.relay)}/v1/connect/${link.computerId}`);
  await socket.opened;
  try {
    socket.ws.send(JSON.stringify({ pair: await pairingTag(link.secret) }));
    const ready = await socket.next();
    if (!('text' in ready) || JSON.parse(ready.text).t !== 'ready') throw new Error('The relay did not let this phone in.');
    const noise = await Initiator.create({ pattern: NOISE_PAIR, s: device, rs: link.computerKey, psk: link.secret });
    socket.ws.send((await noise.writeMessage1(new TextEncoder().encode(JSON.stringify({ name })))).slice().buffer);
    const answer = await socket.next();
    if (!('bytes' in answer)) throw new Error('The computer did not answer.');
    const { payload } = await noise.readMessage2(answer.bytes);
    const { device_id, token } = JSON.parse(new TextDecoder().decode(payload)) as { device_id: string; token: string };
    return { relay: link.relay, computerId: link.computerId, computerKey: link.computerKey, deviceId: device_id, token };
  } finally {
    socket.ws.close(1000);
  }
}

/** Splits a message into Noise payloads: 0 first means more follows, 1 the last part. */
export function chunks(bytes: Uint8Array): Uint8Array[] {
  const parts: Uint8Array[] = [];
  for (let at = 0; at < bytes.length || !parts.length; at += CHUNK) {
    const piece = bytes.subarray(at, at + CHUNK);
    parts.push(concat(Uint8Array.of(at + CHUNK >= bytes.length ? 1 : 0), piece));
  }
  return parts;
}

/**
 * The subset of WebSocket that WsTransport uses, over the relay and Noise: text messages in
 * and out, `readyState` OPEN only after the handshake, and the relay's close code.
 */
export class SecureSocket {
  readyState: number = WebSocket.CONNECTING;
  onmessage: ((e: { data: string }) => void) | null = null;
  onclose: ((e: { code: number; reason: string }) => void) | null = null;
  private ws: WebSocket;
  private transport: Transport | null = null;
  /** Frames are encrypted and decrypted strictly in order. */
  private sending = Promise.resolve();
  private receiving = Promise.resolve();
  private partial: Uint8Array[] = [];
  private size = 0;
  private noise: Promise<Initiator>;
  private ended = false;
  private nextFrameAt = 0;
  private lastFrameAt = Date.now();
  private readonly watchdog: ReturnType<typeof setInterval>;
  private readonly handshakeTimeout: ReturnType<typeof setTimeout>;

  /** `onEnd` hears the relay's close code, such as CLOSE.revoked. */
  constructor(
    paired: Paired,
    device: KeyPair,
    private onEnd?: (code: number) => void,
  ) {
    this.noise = Initiator.create({ pattern: NOISE_IK, s: device, rs: paired.computerKey });
    this.ws = new WebSocket(`${wsBase(paired.relay)}/v1/connect/${paired.computerId}`);
    this.ws.binaryType = 'arraybuffer';
    this.ws.onopen = () => this.ws.send(JSON.stringify({ device_id: paired.deviceId, token: paired.token }));
    this.ws.onmessage = (e) => {
      const data = e.data;
      this.receiving = this.receiving.then(() => this.receive(data)).catch(() => this.fail(4400, 'The computer sent a frame that does not decrypt.'));
    };
    this.ws.onclose = (e) => this.finish(e.code, e.reason);
    this.handshakeTimeout = setTimeout(() => this.fail(CLOSE.timeout, 'The computer handshake timed out.'), 15_000);
    this.watchdog = setInterval(() => {
      if (Date.now() - this.lastFrameAt > 45_000) return this.fail(CLOSE.timeout, 'The relay connection timed out.');
      if (this.ws.readyState === WebSocket.OPEN) this.ws.send('ping');
    }, 15_000);
  }

  private async receive(data: unknown) {
    if (this.ended) return;
    this.lastFrameAt = Date.now();
    if (typeof data === 'string') {
      if (data === 'pong') return;
      if (JSON.parse(data).t === 'ready') this.ws.send((await (await this.noise).writeMessage1(new Uint8Array(0))).slice().buffer);
      return;
    }
    const bytes = new Uint8Array(data as ArrayBuffer);
    if (!this.transport) {
      this.transport = (await (await this.noise).readMessage2(bytes)).transport;
      this.readyState = WebSocket.OPEN;
      clearTimeout(this.handshakeTimeout);
      return;
    }
    const part = await this.transport.decrypt(bytes);
    this.size += part.length - 1;
    if (!part.length || this.size > MAX_MESSAGE) throw new Error('Too big');
    this.partial.push(part.subarray(1));
    if (part[0] !== 1) return;
    const text = new TextDecoder().decode(concat(...this.partial));
    this.partial = [];
    this.size = 0;
    this.onmessage?.({ data: text });
  }

  send(text: string) {
    const transport = this.transport;
    if (!transport || this.readyState !== WebSocket.OPEN) throw new Error('Not connected yet.');
    this.sending = this.sending.then(async () => {
      for (const part of chunks(new TextEncoder().encode(text))) {
        // The relay permits 200 frames per second. Pace large attachments and respect
        // the socket's buffer instead of bursting every encrypted chunk at once.
        const wait = this.nextFrameAt - Date.now();
        if (wait > 0) await new Promise((r) => setTimeout(r, wait));
        while (!this.ended && this.ws.bufferedAmount > CHUNK * 8) await new Promise((r) => setTimeout(r, 25));
        if (this.ended) return;
        this.nextFrameAt = Date.now() + 8;
        this.ws.send((await transport.encrypt(part)).slice().buffer);
      }
    }).catch(() => this.fail(4400, 'Cannot encrypt.'));
  }

  private fail(code: number, reason: string) {
    this.finish(code, reason);
    this.ws.close(1000);
  }

  private finish(code: number, reason: string) {
    if (this.ended) return;
    this.ended = true;
    clearInterval(this.watchdog);
    clearTimeout(this.handshakeTimeout);
    this.readyState = WebSocket.CLOSED;
    this.onEnd?.(code);
    this.onclose?.({ code, reason });
  }

  close() {
    this.ws.close(1000);
    this.finish(1000, '');
  }
}
