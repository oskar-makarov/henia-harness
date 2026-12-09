import { beforeEach, expect, it, vi } from 'vitest';

vi.mock('./transport', () => ({ isDesktop: false }));

type Root = { dataset: Record<string, string | undefined>; setAttribute: ReturnType<typeof vi.fn>; removeAttribute: ReturnType<typeof vi.fn> };
let storage: Map<string, string>;
let root: Root;
let appearance: typeof import('./lib/appearance');

beforeEach(async () => {
  vi.resetModules();
  storage = new Map([['henia.bg.light', JSON.stringify('dawn')]]);
  root = { dataset: { theme: 'dark' }, setAttribute: vi.fn(), removeAttribute: vi.fn() };
  vi.stubGlobal('localStorage', { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => void storage.set(k, v) });
  vi.stubGlobal('document', { documentElement: root });
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => { run(); return 1; });
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  appearance = await import('./lib/appearance');
});

it('starts from what is saved for each theme, the standard look where nothing is', () => {
  expect(appearance.useBackground.getState()).toEqual({ dark: 'default', light: 'dawn' });
});

it('a choice for the theme on screen is saved and painted at once, with transitions off while it swaps', () => {
  appearance.setBackground('dark', 'aurora');
  expect(storage.get('henia.bg.dark')).toBe('"aurora"');
  expect(root.dataset.bg).toBe('aurora');
  expect(root.setAttribute).toHaveBeenCalledWith('data-theme-changing', '');
  expect(root.removeAttribute).toHaveBeenCalledWith('data-theme-changing');
  expect(appearance.useBackground.getState().dark).toBe('aurora');
});

it('a choice for the other theme is saved but leaves the screen as it is', () => {
  appearance.setBackground('light', 'sky');
  expect(storage.get('henia.bg.light')).toBe('"sky"');
  expect(root.dataset.bg).toBeUndefined();
});

it('the standard look carries no data-bg, and a preset of another theme is refused', () => {
  appearance.setBackground('dark', 'aurora');
  appearance.setBackground('dark', 'default');
  expect(root.dataset.bg).toBeUndefined();
  appearance.setBackground('dark', 'dawn');
  expect(storage.get('henia.bg.dark')).toBe('"default"');
  expect(appearance.useBackground.getState().dark).toBe('default');
});

it('switching the theme paints that theme\'s own background', () => {
  appearance.paintBackground(root as unknown as HTMLElement, 'light');
  expect(root.dataset.bg).toBe('dawn');
  appearance.paintBackground(root as unknown as HTMLElement, 'dark');
  expect(root.dataset.bg).toBeUndefined();
});
