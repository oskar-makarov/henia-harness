import type { ClientMessage, Command, ConnectionState, Event, ServerMessage, Transport } from '../protocol/types';
import { expectAnswer, type Answer } from '../protocol/types';
import { diagnosticCode, diagnosticOperation, recordDiagnostic } from '../lib/diagnostics';
import { t } from '../i18n';

/** The protocol version this UI speaks. */
export const PROTOCOL_VERSION = 1;
const RETRY_MS = [250, 500, 1000, 2000, 4000];

interface Pending {
  command: Command;
  resolve: (value: never) => void;
  reject: (error: Error) => void;
  cleanup: () => void;
}

/** What WsTransport needs of a socket: a WebSocket, or a relay channel (remote/client.ts). */
export interface SocketLike {
  readyState: number;
  send(text: string): void;
  close(): void;
  onmessage: ((e: MessageEvent) => void) | null;
  onclose: ((e: CloseEvent) => void) | null;
}

/** A message to the agent cut off without an answer may or may not have arrived: say so. */
function cutOff(command: Command, otherwise: string): Error {
  const message = command.type === 'SendMessage' || (command.type === 'SpaceCoreSend' && command.data.includes('"type":"SendMessage"'));
  return new Error(message ? t('core.notDelivered') : otherwise);
}

/** Talks to the core over its local WebSocket. Reconnects on its own after a drop. */
export class WsTransport implements Transport {
  private socket: SocketLike | null = null;
  private seq = 0;
  private pending = new Map<number, Pending>();
  /** Commands sent while the socket is not open wait here. */
  private outbox: ClientMessage[] = [];
  private listeners = new Set<(sessionId: string, event: Event) => void>();
  private stateListeners = new Set<(state: ConnectionState) => void>();
  private attempts = 0;
  private closed = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private helloTimer: ReturnType<typeof setTimeout> | null = null;
  state: ConnectionState = 'connecting';

  /**
   * `open` makes the socket; `retry` says after a close code whether to reconnect (`true`:
   * after the usual short pause), not to (`false`), or after how many milliseconds.
   * `attempt` counts the reconnects since the last successful one.
   */
  constructor(
    url: string,
    private open: () => SocketLike = () => new WebSocket(url),
    private retry: (code: number, attempt: number) => boolean | number = () => true,
    private helloDeadlineMs = 15_000,
  ) {
    this.connect();
  }

  private setState(state: ConnectionState) {
    this.state = state;
    for (const l of this.stateListeners) l(state);
  }

  private connect() {
    this.timer = null;
    recordDiagnostic({ area: 'transport', action: 'connect', phase: 'begin' });
    const socket = this.open();
    this.socket = socket;
    this.helloTimer = setTimeout(() => {
      if (this.socket === socket && this.state !== 'open') {
        recordDiagnostic({ area: 'transport', action: 'timeout', phase: 'state', code: 'timeout' });
        socket.close();
      }
    }, this.helloDeadlineMs);
    socket.onmessage = (e) => {
      if (this.socket === socket) this.receive(JSON.parse(String(e.data)) as ServerMessage);
    };
    socket.onclose = (e) => {
      if (this.socket !== socket) return;
      recordDiagnostic({ area: 'transport', action: 'close', phase: 'state', ...(e.code >= 1000 && e.code <= 4999 ? { close_code: e.code } : {}) });
      if (this.helloTimer) clearTimeout(this.helloTimer);
      this.socket = null;
      // Answers to commands in flight are lost with the connection.
      for (const [id, p] of this.pending) this.fail(id, cutOff(p.command, 'The connection to the core was lost.'));
      this.outbox = [];
      if (this.closed) return;
      this.setState('closed');
      const wait = this.retry(e.code, this.attempts);
      if (wait === false) return;
      const pause = wait === true ? RETRY_MS[Math.min(this.attempts, RETRY_MS.length - 1)] : wait;
      this.attempts++;
      this.timer = setTimeout(() => this.connect(), pause);
    };
  }

  /** Reconnects at once when a reconnect is waiting, such as when the page comes back. */
  reconnectNow(force = false) {
    if (this.closed || (!this.timer && !force)) return;
    if (this.timer) clearTimeout(this.timer);
    if (this.helloTimer) clearTimeout(this.helloTimer);
    const old = this.socket;
    this.socket = null;
    old?.close();
    for (const [id, p] of this.pending) this.fail(id, cutOff(p.command, 'The connection to the core was restarted.'));
    this.outbox = [];
    this.setState('connecting');
    this.connect();
  }

  private receive(message: ServerMessage) {
    if (message.kind === 'hello') {
      recordDiagnostic({ area: 'transport', action: 'ready', phase: 'state', code: 'ok' });
      if (this.helloTimer) clearTimeout(this.helloTimer);
      if (message.protocol_version !== PROTOCOL_VERSION) {
        console.error(`Core speaks protocol ${message.protocol_version}, the UI speaks ${PROTOCOL_VERSION}.`);
      }
      this.attempts = 0;
      const outbox = this.outbox;
      this.outbox = [];
      for (const m of outbox) {
        try { this.socket!.send(JSON.stringify(m)); }
        catch (error) { this.fail(m.id, error instanceof Error ? error : new Error(String(error))); }
      }
      this.setState('open');
    } else if (message.kind === 'response') {
      const p = this.pending.get(message.id);
      if (!p) return;
      this.pending.delete(message.id);
      p.cleanup();
      if (message.error !== null) p.reject(new Error(message.error));
      else {
        try {
          p.resolve(expectAnswer(p.command, message.result) as never);
        } catch (error) {
          p.reject(error as Error);
        }
      }
    } else {
      for (const l of this.listeners) l(message.session_id, message.event);
    }
  }

  private fail(id: number, error: Error) {
    const pending = this.pending.get(id);
    if (!pending) return;
    this.pending.delete(id);
    this.outbox = this.outbox.filter((message) => message.id !== id);
    pending.cleanup();
    pending.reject(error);
  }

  request<C extends Command>(command: C, options?: { signal?: AbortSignal; timeoutMs?: number }): Promise<Answer<C>> {
    if (this.closed) {
      recordDiagnostic({ area: 'transport', action: 'failure', phase: 'end', operation: diagnosticOperation(command.type), code: 'connection_lost' });
      return Promise.reject(new Error('The connection to the core is closed.'));
    }
    if (options?.signal?.aborted) {
      recordDiagnostic({ area: 'transport', action: 'abort', phase: 'end', operation: diagnosticOperation(command.type), code: 'aborted' });
      return Promise.reject(new DOMException('Cancelled.', 'AbortError'));
    }
    const id = ++this.seq;
    const started = performance.now(), operation = diagnosticOperation(command.type);
    recordDiagnostic({ area: 'transport', action: 'request', phase: 'begin', request_id: id, operation });
    const message: ClientMessage = { id, command };
    return new Promise<Answer<C>>((resolve, reject) => {
      const accepted = (value: Answer<C>) => {
        recordDiagnostic({ area: 'transport', action: 'response', phase: 'end', request_id: id, operation, elapsed_ms: Math.min(86400000, Math.max(0, Math.round(performance.now() - started))), code: 'ok' });
        resolve(value);
      };
      const refused = (error: Error) => {
        const code = diagnosticCode(error);
        recordDiagnostic({ area: 'transport', action: code === 'aborted' ? 'abort' : code === 'timeout' ? 'timeout' : 'failure', phase: 'end', request_id: id, operation, elapsed_ms: Math.min(86400000, Math.max(0, Math.round(performance.now() - started))), code });
        reject(error);
      };
      const abort = () => this.fail(id, new DOMException('Cancelled.', 'AbortError'));
      const timer = options?.timeoutMs ? setTimeout(() => this.fail(id, cutOff(command, 'The core did not acknowledge the request in time. Check the conversation before retrying.')), options.timeoutMs) : null;
      this.pending.set(id, { command, resolve: accepted as (v: never) => void, reject: refused, cleanup: () => {
        if (timer) clearTimeout(timer);
        options?.signal?.removeEventListener('abort', abort);
      } });
      options?.signal?.addEventListener('abort', abort, { once: true });
      try {
        if (this.state === 'open' && this.socket?.readyState === WebSocket.OPEN) this.socket.send(JSON.stringify(message));
        else this.outbox.push(message);
      } catch (error) { this.fail(id, error instanceof Error ? error : new Error(String(error))); }
    });
  }

  subscribe(listener: (sessionId: string, event: Event) => void) {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  onState(listener: (state: ConnectionState) => void) {
    this.stateListeners.add(listener);
    return () => {
      this.stateListeners.delete(listener);
    };
  }

  close() {
    this.closed = true;
    for (const [id, p] of this.pending) this.fail(id, cutOff(p.command, 'The connection to the core is closed.'));
    if (this.timer) clearTimeout(this.timer);
    if (this.helloTimer) clearTimeout(this.helloTimer);
    this.socket?.close();
  }
}
