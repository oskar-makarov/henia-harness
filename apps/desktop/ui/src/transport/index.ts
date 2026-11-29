import type { Command, ConnectionState, Event, Transport } from '../protocol/types';
import type { Answer } from '../protocol/types';
import { WsTransport } from './ws';
import { spaceClient, SpaceSocket } from '../lib/spaceClient';
import { dataMissing, failStart, moving, reach, type Stage } from '../lib/startup';

/**
 * Where the UI runs: inside the desktop app, against a core given by address, on mock data,
 * or as the phone app at app.henia.site, through the relay (vite build --mode remote).
 */
export type Mode = 'app' | 'core' | 'mock' | 'remote' | 'space';

/** The phone app: the core refuses settings to it, so the UI does not offer them. */
export const remoteClient = import.meta.env.MODE === 'remote';
let provideRemote: (t: Transport) => void = () => undefined;
const remoteTransport = new Promise<Transport>((resolve) => (provideRemote = resolve));
/** Hands the phone app's transport over once the phone is paired and unlocked. */
export const setRemoteTransport = (t: Transport) => provideRemote(t);

const params = new URLSearchParams(globalThis.location?.search ?? '');
const inTauri = !spaceClient && typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/** The demo data loads only where it is used: screenshots and a browser without a core. */
const mock = async () => new (await import('./mock')).MockTransport(1, Number(params.get('perf')) || 0);

async function connect(): Promise<{ mode: Mode; inner: Transport }> {
  if (spaceClient) return { mode: 'space', inner: new WsTransport('', () => new SpaceSocket(), (code) => code !== 1008, 60_000) };
  if (remoteClient && !params.has('mock')) return { mode: 'remote', inner: await remoteTransport };
  if (params.has('mock') || import.meta.env.VITE_TRANSPORT === 'mock') {
    return { mode: 'mock', inner: await mock() };
  }
  if (inTauri) {
    // The desktop shell starts the core in its own process and hands out the address.
    // The splash screen follows its stages while it opens.
    const { invoke } = await import('@tauri-apps/api/core');
    for (;;) {
      const status = await invoke<{ stage: Stage; endpoint: string | null; error: string | null; progress: [number, number] | null; missing: string | null }>('startup_status');
      if (status.error) {
        failStart(status.error);
        break;
      }
      if (status.missing) {
        // Nothing opens until the user says where the data is: the splash screen asks.
        dataMissing(status.missing);
        return new Promise<never>(() => undefined);
      }
      moving(status.progress);
      if (status.endpoint) break;
      reach(status.stage);
      await new Promise((r) => setTimeout(r, 40));
    }
    const url = await invoke<string>('core_endpoint');
    reach('connect');
    return { mode: 'app', inner: new WsTransport(url) };
  }
  // A core started by hand: henia-core serve, then open the UI with ?core=<ws url with token>.
  const url = params.get('core') ?? import.meta.env.VITE_CORE_URL;
  if (url) return { mode: 'core', inner: new WsTransport(url) };
  // A plain browser without a core: show the mock data instead of an empty window.
  return { mode: 'mock', inner: await mock() };
}

const ready = connect();
export const transportMode = ready.then((r) => r.mode);
export const isDesktop = inTauri;

const eventListeners = new Set<(sessionId: string, event: Event) => void>();
const stateListeners = new Set<(state: ConnectionState) => void>();
void ready.then(({ inner }) => {
  inner.subscribe((id, e) => eventListeners.forEach((l) => l(id, e)));
  inner.onState((s) => stateListeners.forEach((l) => l(s)));
}, () => undefined); // Connection failures reach requests and transportMode.

const TIMEOUT = 'The core did not acknowledge the request in time. Check the conversation before retrying.';

function waitForReady(signal?: AbortSignal, timeoutMs?: number): typeof ready {
  if (!signal && !timeoutMs) return ready;
  return new Promise((resolve, reject) => {
    let settled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    const finish = (complete: () => void) => {
      if (settled) return;
      settled = true;
      if (timer !== undefined) clearTimeout(timer);
      signal?.removeEventListener('abort', abort);
      complete();
    };
    const abort = () => finish(() => reject(signal?.reason ?? new DOMException('Cancelled.', 'AbortError')));
    signal?.addEventListener('abort', abort, { once: true });
    if (timeoutMs) timer = setTimeout(() => finish(() => reject(new Error(TIMEOUT))), timeoutMs);
    ready.then((value) => finish(() => resolve(value)), (error) => finish(() => reject(error)));
  });
}

/** The one transport of the app. Commands wait until the connection is chosen. */
export const transport: Transport = {
  async request<C extends Command>(command: C, options?: { signal?: AbortSignal; timeoutMs?: number }): Promise<Answer<C>> {
    options?.signal?.throwIfAborted();
    const started = performance.now();
    const { inner } = await waitForReady(options?.signal, options?.timeoutMs);
    options?.signal?.throwIfAborted();
    if (options?.timeoutMs) {
      const remaining = options.timeoutMs - (performance.now() - started);
      if (remaining <= 0) throw new Error(TIMEOUT);
      return inner.request(command, { ...options, timeoutMs: remaining });
    }
    return inner.request(command, options);
  },
  subscribe(listener) {
    eventListeners.add(listener);
    return () => {
      eventListeners.delete(listener);
    };
  },
  onState(listener) {
    stateListeners.add(listener);
    return () => {
      stateListeners.delete(listener);
    };
  },
};

