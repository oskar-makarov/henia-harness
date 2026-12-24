import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.mock('./transport', () => ({ isDesktop: false }));

type Root = { dataset: Record<string, string | undefined>; setAttribute: ReturnType<typeof vi.fn>; removeAttribute: ReturnType<typeof vi.fn> };
const SPACE = '0123456789abcdef0123456789abcdef';
const OTHER = 'fedcba9876543210fedcba9876543210';
let storage: Map<string, string>;
let root: Root;

const load = async () => {
  vi.resetModules();
  vi.stubGlobal('localStorage', { getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => void storage.set(k, v) });
  vi.stubGlobal('document', { documentElement: root });
  return { appearance: await import('./lib/appearance'), client: await import('./lib/spaceClient') };
};

beforeEach(() => {
  storage = new Map();
  root = { dataset: { theme: 'dark' }, setAttribute: vi.fn(), removeAttribute: vi.fn() };
  vi.stubGlobal('requestAnimationFrame', (run: () => void) => { run(); return 1; });
  vi.stubGlobal('cancelAnimationFrame', vi.fn());
  vi.stubGlobal('window', undefined);
});

describe('one look for every space (the default)', () => {
  it('is on without any saved setting, and an Office space shows the local look', async () => {
    storage.set('henia.theme', '"light"');
    storage.set('henia.bg.light', '"dawn"');
    storage.set('henia.bg.dark', '"aurora"');
    const { appearance } = await load();
    expect(appearance.useAppearance.getState().sync).toBe(true);
    expect(appearance.lookOf(SPACE)).toEqual({ theme: 'light', backgrounds: { dark: 'aurora', light: 'dawn' }, background: 'dawn', bubbles: { dark: 'default', light: 'default' }, bubble: 'default' });
  });

  it('a change made while on is the local one and every space follows it at once', async () => {
    const { appearance } = await load();
    appearance.setBackground('dark', 'ocean');
    appearance.saveTheme(appearance.effectiveScope(), 'light');
    expect(storage.get('henia.bg.dark')).toBe('"ocean"');
    expect(storage.get('henia.theme')).toBe('"light"');
    expect(appearance.lookOf(SPACE).theme).toBe('light');
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('ocean');
    expect([...storage.keys()].some((k) => k.startsWith('henia.look.'))).toBe(false);
  });

  it('the window paints the space on screen only when spaces are told apart', async () => {
    const { appearance } = await load();
    appearance.setScope(SPACE);
    expect(appearance.effectiveScope()).toBeNull();
    appearance.setSync(false);
    expect(appearance.effectiveScope()).toBe(SPACE);
  });
});

describe('a look for each space', () => {
  it('turning the sharing off keeps what every known space shows now, and the choice survives a restart', async () => {
    storage.set('henia.bg.dark', '"forest"');
    let { appearance } = await load();
    appearance.setSync(false, [SPACE, OTHER]);
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('forest');
    appearance.setBackground('dark', 'garnet', SPACE);
    appearance.saveTheme(SPACE, 'light');
    expect(appearance.lookOf(SPACE).theme).toBe('light');
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('garnet');
    // The other space and the local one are not touched.
    expect(appearance.lookOf(OTHER)).toMatchObject({ theme: 'dark', background: 'forest' });
    expect(appearance.lookOf(null)).toMatchObject({ theme: 'dark', background: 'forest' });
    expect(storage.get('henia.bg.dark')).toBe('"forest"');
    expect(storage.get('henia.appearance.sync')).toBe('false');
    ({ appearance } = await load());
    expect(appearance.useAppearance.getState().sync).toBe(false);
    expect(appearance.lookOf(SPACE)).toMatchObject({ theme: 'light' });
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('garnet');
  });

  it('the local look is edited on its own while an Office space is on screen', async () => {
    const { appearance } = await load();
    appearance.setSync(false, [SPACE]);
    appearance.setScope(SPACE);
    appearance.setBackground('dark', 'steel', null);
    expect(appearance.lookOf(null).backgrounds.dark).toBe('steel');
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('default');
    expect(root.dataset.bg).toBeUndefined();
    appearance.setBackground('dark', 'midnight');
    expect(root.dataset.bg).toBe('midnight');
  });

  it('turning the sharing on again shows the local look and keeps the others for later', async () => {
    const { appearance } = await load();
    appearance.setSync(false, [SPACE]);
    appearance.setBackground('dark', 'dusk', SPACE);
    appearance.setSync(true);
    expect(appearance.lookOf(SPACE).background).toBe('default');
    appearance.setSync(false);
    expect(appearance.lookOf(SPACE).background).toBe('dusk');
  });

  it('refuses a preset of the other theme and a space name that is not an id', async () => {
    const { appearance } = await load();
    appearance.setSync(false, [SPACE]);
    appearance.setBackground('dark', 'dawn', SPACE);
    appearance.setBackground('dark', 'aurora', '../x');
    expect(appearance.lookOf(SPACE).backgrounds.dark).toBe('default');
    expect(storage.has('henia.look.../x')).toBe(false);
  });

  it('drops wrong parts of a saved look instead of painting them', async () => {
    storage.set(`henia.look.${SPACE}`, JSON.stringify({ theme: 'purple', dark: 'x";}body{', light: 'sky' }));
    const { appearance } = await load();
    expect(appearance.readLook(SPACE)).toEqual({ light: 'sky' });
    storage.set(`henia.look.${SPACE}`, '{broken');
    expect(appearance.readLook(SPACE)).toEqual({});
  });
});

describe('the colour of the user\'s messages', () => {
  it('is saved for its theme and painted at once; the background\'s own colour carries no mark', async () => {
    let { appearance } = await load();
    appearance.setBubble('dark', 'rose');
    expect(root.dataset.msg).toBe('rose');
    expect(storage.get('henia.msg.dark')).toBe('"rose"');
    appearance.setBubble('light', 'blue');
    expect(root.dataset.msg).toBe('rose');
    appearance.setBubble('dark', 'url(x)');
    expect(root.dataset.msg).toBe('rose');
    ({ appearance } = await load());
    expect(appearance.lookOf(null).bubbles).toEqual({ dark: 'rose', light: 'blue' });
    appearance.setBubble('dark', 'default');
    expect(root.dataset.msg).toBeUndefined();
  });

  it('is told apart by space together with the rest of the look, and survives a change of background', async () => {
    let { appearance } = await load();
    appearance.setBubble('dark', 'sage');
    appearance.setSync(false, [SPACE]);
    appearance.setBubble('dark', 'gray', SPACE);
    appearance.setBackground('dark', 'ocean', SPACE);
    expect(appearance.lookOf(null).bubble).toBe('sage');
    expect(appearance.lookOf(SPACE)).toMatchObject({ background: 'ocean', bubble: 'gray' });
    ({ appearance } = await load());
    expect(appearance.lookOf(SPACE)).toMatchObject({ background: 'ocean', bubble: 'gray' });
  });
});

describe('the old keys', () => {
  it('keep their choice for the local space and for every space after the update', async () => {
    // Saved by 0.1.49: only the background of each theme and the theme itself.
    storage.set('henia.bg.dark', '"ember"');
    storage.set('henia.bg.light', '"sand"');
    storage.set('henia.theme', '"dark"');
    const { appearance } = await load();
    expect(appearance.useBackground.getState()).toEqual({ dark: 'ember', light: 'sand' });
    expect(appearance.lookOf(null).background).toBe('ember');
    expect(appearance.lookOf(SPACE).background).toBe('ember');
    appearance.setSync(false, [SPACE]);
    expect(appearance.lookOf(SPACE).background).toBe('ember');
    expect(storage.get('henia.bg.dark')).toBe('"ember"');
  });
});

describe('a page inside an Office frame', () => {
  const framedPage = async () => {
    const loaded = await load();
    vi.stubGlobal('window', { parent: {}, addEventListener: vi.fn() });
    return loaded;
  };

  it('paints the background its host sent, for the theme it shows', async () => {
    const { appearance, client } = await framedPage();
    client.useSpaceHistory.setState({ backgrounds: client.spaceBackgrounds({ dark: 'aurora', light: 'dawn' }) });
    expect(appearance.currentBackground('dark')).toBe('aurora');
    expect(appearance.currentBackground('light')).toBe('dawn');
    appearance.paintBackground(root as unknown as HTMLElement, 'dark');
    expect(root.dataset.bg).toBe('aurora');
  });

  it('never takes the host\'s data for another theme, an unknown id or anything that is not a plain id', async () => {
    const { appearance, client } = await framedPage();
    expect(client.spaceBackgrounds({ dark: 'dawn', light: 'aurora' })).toEqual({ dark: 'default', light: 'default' });
    expect(client.spaceBackgrounds({ dark: 'url(https://x.test/a.png)', light: '</style><script>' })).toEqual({ dark: 'default', light: 'default' });
    expect(client.spaceBackgrounds({ dark: { toString: () => 'aurora' } })).toEqual({ dark: 'default', light: 'default' });
    expect(client.spaceBackgrounds('aurora')).toBeNull();
    expect(client.spaceBackgrounds(null)).toBeNull();
    client.useSpaceHistory.setState({ backgrounds: { dark: 'nope', light: 'default' } });
    expect(appearance.currentBackground('dark')).toBe('default');
  });

  it('takes the message colour of its host, only by a name it knows', async () => {
    const { appearance, client } = await framedPage();
    expect(appearance.currentBubble('dark')).toBe('default');
    client.useSpaceHistory.setState({ bubbles: client.spaceBubbles({ dark: 'teal', light: '#fff;}' }) });
    expect(appearance.currentBubble('dark')).toBe('teal');
    expect(appearance.currentBubble('light')).toBe('default');
    expect(client.spaceBubbles('teal')).toBeNull();
  });

  it('has the standard look until the host says anything, and ignores its own storage', async () => {
    storage.set('henia.bg.dark', '"aurora"');
    const { appearance } = await framedPage();
    expect(appearance.currentBackground('dark')).toBe('default');
    root.dataset.bg = 'aurora';
    appearance.paintBackground(root as unknown as HTMLElement, 'dark');
    expect(root.dataset.bg).toBeUndefined();
  });

  it('is not repainted for the space on screen: the host owns that', async () => {
    const { appearance } = await framedPage();
    appearance.setSync(false, [SPACE]);
    appearance.setScope(SPACE);
    expect(appearance.effectiveScope()).toBeNull();
  });
});
