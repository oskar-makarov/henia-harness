import { beforeAll, expect, it, vi } from 'vitest';

vi.mock('../transport', () => ({ remoteClient: false, isDesktop: false, transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() } }));
let useApp: typeof import('./store').useApp;

beforeAll(async () => {
  const kept = new Map<string, string>();
  vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  ({ useApp } = await import('./store'));
});

it('marks the session while its engine changes, ignores a second change, and clears on a failure with a message', async () => {
  useApp.setState({ activeId: 's1', toast: null });
  let finish!: () => void;
  const first = useApp.getState().changeEngine('model', () => new Promise<void>((resolve) => { finish = resolve; }));
  expect(useApp.getState().engineBusy).toEqual({ s1: 'model' });
  const again = vi.fn(() => Promise.resolve());
  await useApp.getState().changeEngine('effort', again);
  expect(again).not.toHaveBeenCalled();
  finish();
  await first;
  expect(useApp.getState().engineBusy).toEqual({});

  await useApp.getState().changeEngine('model', () => Promise.reject(new Error('The agent did not start.')));
  expect(useApp.getState().engineBusy).toEqual({});
  expect(useApp.getState().toast).toBe('The agent did not start.');
});
