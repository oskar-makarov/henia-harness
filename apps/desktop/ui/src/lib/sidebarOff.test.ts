import { beforeAll, expect, it, vi } from 'vitest';
import { t } from '../i18n';

vi.mock('../transport', () => ({ remoteClient: false, isDesktop: false, transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() } }));
let useApp: typeof import('../state/store').useApp;
let allCommands: typeof import('./commands').allCommands;

beforeAll(async () => {
  const kept = new Map<string, string>();
  vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  ({ useApp } = await import('../state/store'));
  ({ allCommands } = await import('./commands'));
  (await import('./builtins')).installBuiltins();
});

it('folds the session list away, remembers it, and the palette command turns it back', async () => {
  expect(useApp.getState().sidebarOff).toBe(false);
  useApp.setState({ view: 'session' });
  const command = (await allCommands()).find((c) => c.id === 'sidebar.toggle')!;
  expect(command.title()).toBe(t('sidebar.hide'));
  await command.run?.('');
  expect(useApp.getState().sidebarOff).toBe(true);
  expect(JSON.parse(localStorage.getItem('henia.sidebarOff')!)).toBe(true);
  expect(command.title()).toBe(t('sidebar.show'));
  await command.run?.('');
  expect(useApp.getState().sidebarOff).toBe(false);
  expect(JSON.parse(localStorage.getItem('henia.sidebarOff')!)).toBe(false);
});
