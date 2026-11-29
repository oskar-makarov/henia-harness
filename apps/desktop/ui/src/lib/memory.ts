// Long-term memory: the GAIM service, a remote MCP server with an OAuth sign-in, which the
// core connects and adds to the system prompt as a block the user sees and edits.
import { create } from 'zustand';
import type { MemoryStatus } from '@protocol/MemoryStatus';
import type { MemoryUsage } from '@protocol/MemoryUsage';
import { transport } from '../transport';

export const MEMORY_URL = 'https://gaim.tech/mcp';

interface State {
  status: MemoryStatus | null;
  error: string | null;
  load(): Promise<MemoryStatus | null>;
  enable(): Promise<void>;
  reconnect(): Promise<void>;
  disable(): Promise<void>;
  setPrompt(text: string | null): Promise<void>;
  setInPrompt(enabled: boolean): Promise<void>;
}

let watching: ReturnType<typeof setInterval> | undefined;
const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export const useMemory = create<State>((set, get) => {
  /** The core sends no event about memory: while the browser sign-in runs, ask until it ends. */
  const follow = (s: MemoryStatus) => {
    clearInterval(watching);
    if (s.state !== 'signing_in') return;
    watching = setInterval(() => {
      void get().load().then((v) => {
        if (!v || v.state !== 'signing_in') clearInterval(watching);
      });
    }, 1000);
  };
  const act = async (run: () => Promise<MemoryStatus>) => {
    try {
      const status = await run();
      set({ status, error: null });
      follow(status);
    } catch (e) {
      set({ error: message(e) });
    }
  };
  const after = async (run: () => Promise<unknown>) => {
    try {
      await run();
      await get().load();
    } catch (e) {
      set({ error: message(e) });
    }
  };
  return {
    status: null,
    error: null,
    async load() {
      try {
        const { memory } = await transport.request({ type: 'GetMemory' });
        set({ status: memory, error: null });
        return memory;
      } catch (e) {
        set({ error: message(e) });
        return null;
      }
    },
    enable: () => act(async () => (await transport.request({ type: 'EnableMemory' })).memory),
    reconnect: () => act(async () => (await transport.request({ type: 'ReconnectMemory' })).memory),
    disable: () => act(async () => (await transport.request({ type: 'DisableMemory' })).memory),
    setPrompt: (text) => after(() => transport.request({ type: 'SetMemoryPrompt', text })),
    setInPrompt: (enabled) => after(() => transport.request({ type: 'SetMemoryInPrompt', enabled })),
  };
});

/** The memory server among connectors: it is managed in Memory, not there. */
export const isMemoryServer = (url: string | null | undefined) => !!url && url.replace(/\/+$/, '') === MEMORY_URL;

// A new reading of the records and limit, or memory connected or gone, as the core sends it.
transport.subscribe((_, e) => {
  if (e.type === 'MemoryUpdated') useMemory.setState({ status: e.memory, error: null });
});

export type UsageLevel = 'ok' | 'near' | 'full';

/** How full memory is: `near` from the server's warning share on, `full` when saves are refused. */
export function usageLevel(u: MemoryUsage): UsageLevel {
  const limit = u.records_limit;
  if (u.over_limit || (limit !== null && limit > 0 && u.records_used >= limit)) return 'full';
  if (limit !== null && limit > 0 && u.records_used / limit >= (u.warn_at > 0 && u.warn_at <= 1 ? u.warn_at : 0.8)) return 'near';
  return 'ok';
}
