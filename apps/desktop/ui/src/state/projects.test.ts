import { beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import { emptySession } from './reducer';
import type { SessionInfo } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';

vi.mock('../transport', () => ({ remoteClient: false, isDesktop: false, transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() } }));

let useApp: typeof import('./store').useApp;
const data = new Map<string, string>();
const info = (id: string, project_path: string): SessionInfo => ({
  ...MAIN_SESSION, id, project_path, title: id, state: 'idle', permission_mode: 'ask', provider_id: null, model: null,
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1,
});

beforeAll(async () => {
  vi.stubGlobal('localStorage', { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => data.set(k, v), removeItem: (k: string) => data.delete(k) });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn() }));
  ({ useApp } = await import('./store'));
});

beforeEach(() => {
  data.clear();
  const a = info('a', '/a'), b = info('b', '/b');
  useApp.setState({ projects: ['/a', '/b', '/empty'], projectPath: '/a', activeId: 'a', summaries: [a, b], sessions: { a: emptySession(a), b: emptySession(b) }, view: 'session' });
});

describe('working folders', () => {
  it('opens the selected folder session and clears the old session for an empty folder', () => {
    useApp.getState().setProject('/b');
    expect(useApp.getState()).toMatchObject({ projectPath: '/b', activeId: 'b' });
    useApp.getState().setProject('/empty');
    expect(useApp.getState()).toMatchObject({ projectPath: '/empty', activeId: null, view: 'session' });
  });

  it('removes only the folder shortcut, preserves sessions, and allows adding it again', () => {
    useApp.getState().removeProject('/a');
    expect(useApp.getState()).toMatchObject({ projects: ['/b', '/empty'], projectPath: '/b', activeId: 'b' });
    expect(useApp.getState().summaries.some((s) => s.id === 'a')).toBe(true);
    expect(JSON.parse(data.get('henia.hiddenProjects')!)).toEqual(['/a']);
    useApp.getState().addProject('/a');
    expect(useApp.getState().projects).toContain('/a');
    expect(useApp.getState().activeId).toBe('a');
    expect(JSON.parse(data.get('henia.hiddenProjects')!)).toEqual([]);
  });
});
