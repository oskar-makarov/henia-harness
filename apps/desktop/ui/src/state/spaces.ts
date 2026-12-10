import { create } from 'zustand';
import type { Space } from '@protocol/Space';
import type { SpaceSession } from '@protocol/SpaceSession';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import type { ConnectionState } from '../protocol/types';
import { transport } from '../transport';
import { frameUrl } from '../lib/files';

type Frame = { url: string; width: number; height: number };
interface SpacesState {
  profiles: Space[];
  visited: string[];
  activeId: string | null;
  projectId: string | null;
  sessionId: string | null;
  sessions: SpaceSession[];
  frames: Record<string, Frame>;
  dialogId: string | null;
  creating: boolean;
  legacy: boolean;
  error: string | null;
  runtimeUpdates: Record<string, SpaceRuntimeUpdate>;
  runtimeUpdatePending: Record<string, boolean>;
  runtimeUpdateErrors: Record<string, boolean>;
  init(): Promise<void>;
  loadRuntimeUpdate(id: string): Promise<void>;
  checkRuntimeUpdate(id: string): Promise<void>;
  select(id: string | null): void;
  selectProject(id: string): void;
  selectSession(id: string | null): void;
  refresh(id: string): Promise<void>;
  replace(space: Space): void;
}

let started = false;
let generation = 0;
let connection: ConnectionState | undefined;
const events = new Map<string, number>();
const retired = new Map<string, Set<string>>();
const requests = new Map<string, number>();

function runtimeEvent(id: string, update: SpaceRuntimeUpdate) {
  if (connection && connection !== 'open') return;
  events.set(id, (events.get(id) ?? 0) + 1);
  const before = useSpaces.getState().runtimeUpdates[id];
  if (retired.get(id)?.has(update.epoch)) return;
  if (before?.epoch === update.epoch && update.revision <= before.revision) return;
  if (before && before.epoch !== update.epoch) {
    const epochs = retired.get(id) ?? new Set<string>();
    epochs.add(before.epoch); retired.set(id, epochs);
  }
  useSpaces.setState(s => ({ runtimeUpdates: { ...s.runtimeUpdates, [id]: update }, runtimeUpdateErrors: { ...s.runtimeUpdateErrors, [id]: false } }));
}

async function requestRuntimeUpdate(id: string, check: boolean) {
  const state = useSpaces.getState();
  if (state.runtimeUpdatePending[id]) return;
  const current = generation, event = events.get(id), before = state.runtimeUpdates[id];
  const request = (requests.get(id) ?? 0) + 1; requests.set(id, request);
  const live = () => generation === current && requests.get(id) === request;
  const unchanged = () => live() && events.get(id) === event && useSpaces.getState().runtimeUpdates[id] === before;
  useSpaces.setState(s => ({ runtimeUpdatePending: { ...s.runtimeUpdatePending, [id]: true }, runtimeUpdateErrors: { ...s.runtimeUpdateErrors, [id]: false } }));
  try {
    const { update } = await transport.request({ type: check ? 'CheckSpaceRuntimeUpdate' : 'GetSpaceRuntimeUpdate', space_id: id }, { timeoutMs: 10_000 });
    if (unchanged() && (!before || (before.epoch === update.epoch && update.revision >= before.revision))) {
      useSpaces.setState(s => ({ runtimeUpdates: { ...s.runtimeUpdates, [id]: update } }));
    }
  } catch {
    if (unchanged()) useSpaces.setState(s => ({ runtimeUpdateErrors: { ...s.runtimeUpdateErrors, [id]: true } }));
  } finally {
    if (live()) useSpaces.setState(s => ({ runtimeUpdatePending: { ...s.runtimeUpdatePending, [id]: false } }));
  }
}
const ACTIVE = 'henia.activeSpace';
function saved() { try { return localStorage.getItem(ACTIVE); } catch { return null; } }
export const useSpaces = create<SpacesState>((set, get) => ({
  profiles: [], visited: [], activeId: saved(), projectId: null, sessionId: null, sessions: [], frames: {}, dialogId: null, creating: false, legacy: false, error: null,
  runtimeUpdates: {}, runtimeUpdatePending: {}, runtimeUpdateErrors: {},
  loadRuntimeUpdate: id => requestRuntimeUpdate(id, false),
  checkRuntimeUpdate: id => requestRuntimeUpdate(id, true),
  async init() {
    if (started) return;
    started = true;
    transport.subscribe((_, e) => {
      if (e.type === 'SpaceFrame') set((s) => ({ frames: { ...s.frames, [e.space_id]: { url: frameUrl(e.frame), width: e.width, height: e.height } } }));
      if (e.type === 'SpaceRuntimeUpdateChanged') runtimeEvent(e.space_id, e.update);
    });
    // A list that did not arrive (a phone whose link dropped) is asked for again on the next
    // connection: without it the switcher says "Local" and the chosen space never opens.
    let loaded = false;
    let loading = false;
    const load = async () => {
      if (loaded || loading) return;
      loading = true;
      try {
        const { spaces } = await transport.request({ type: 'ListSpaces' });
        loaded = true;
        set({ profiles: spaces, visited: get().activeId ? [get().activeId!] : [], error: null });
        const id = get().activeId;
        if (id && !spaces.some((s) => s.id === id)) get().select(null);
        if (id && spaces.some((s) => s.id === id)) set({ projectId: spaces.find((s) => s.id === id)?.projects[0]?.id ?? null });
      } catch (error) { set({ error: String(error) }); }
      finally { loading = false; }
    };
    transport.onState(next => {
      if (next === 'open') void load();
      if (next === connection) return;
      connection = next; generation++; events.clear(); retired.clear(); requests.clear();
      set({ runtimeUpdates: {}, runtimeUpdatePending: {}, runtimeUpdateErrors: {} });
      const id = get().dialogId;
      if (next === 'open' && id) void get().loadRuntimeUpdate(id);
    });
    await load();
  },
  select(id) {
    set({ activeId: id, visited: id && !get().visited.includes(id) ? [...get().visited, id] : get().visited, legacy: false, projectId: get().profiles.find((s) => s.id === id)?.projects[0]?.id ?? null, sessionId: null, sessions: [], error: null });
    try { if (id) localStorage.setItem(ACTIVE, id); else localStorage.removeItem(ACTIVE); } catch { /* Keep the choice in this window. */ }
  },
  selectProject(projectId) { set({ projectId, sessionId: null }); },
  selectSession(sessionId) { set({ sessionId }); },
  replace(space) { set((s) => ({ profiles: [...s.profiles.filter((p) => p.id !== space.id), space] })); },
  async refresh(id) {
    await transport.request({ type: 'OpenSpace', space_id: id });
    const { space } = await transport.request({ type: 'RefreshSpace', space_id: id });
    get().replace(space);
    const { sessions } = space.adapter === 'browser_runtime' ? { sessions: [] } : await transport.request({ type: 'ListSpaceSessions', space_id: id });
    if (get().activeId !== id) return;
    set({ sessions: sessions.sort((a, b) => b.last - a.last), projectId: space.projects.some((p) => p.id === get().projectId) ? get().projectId : space.projects[0]?.id ?? null, error: null });
  },
}));
