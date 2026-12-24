import { readFileSync } from 'node:fs';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { BG_KEY, bubbleColors, BUBBLE_KEY, distance, STANDARD_BUBBLE, STATUS_TEXT, backgroundsFor, canvasOf, canvasSamples, contrast, DEFAULT_BG, DEFAULT_CANVAS, isBackground, mix, readBackground, renderCss, rgb, SEEDS, tokens, type RGB, type Theme } from './lib/backgrounds';
import { en } from './i18n/en';

const AA = 4.5;
const css = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');
const themes: Theme[] = ['dark', 'light'];

/** The tokens of one theme block of tokens.css, the standard look, that are plain hex colours. */
function standard(theme: Theme): Record<string, RGB> {
  const source = css('./styles/tokens.css');
  const at = source.indexOf(`color-scheme: ${theme};`);
  const body = source.slice(at, source.indexOf('\n}', at));
  const out: Record<string, RGB> = {};
  for (const [, name, value] of body.matchAll(/(--[\w-]+):\s*(#[0-9A-Fa-f]{6})\s*;/g)) out[name] = rgb(value);
  return out;
}

/** Status colours are shared by every preset; they must read on every preset's panels too. */
const STATUS = Object.keys(STATUS_TEXT.dark);

/** What a panel's text can sit on: the flat surfaces, and the translucent island over each part of the canvas. */
function grounds(t: Record<string, RGB>, canvas: RGB[], islandAlpha: number): RGB[] {
  const flat = ['--color-bg-base', '--color-bg-app', '--color-bg-sunken', '--color-surface-1', '--color-surface-2', '--color-surface-3', '--color-surface-overlay', '--color-field-bg'].map((k) => t[k]);
  return [...flat, ...canvas.map((c) => mix(c, t['--color-bg-base'], islandAlpha))];
}

function check(label: string, t: Record<string, RGB>, canvas: RGB[], islandAlpha: number, fills = ['--color-accent', '--color-accent-hover', '--color-accent-active']) {
  describe(label, () => {
    const panels = grounds(t, canvas, islandAlpha);
    it.each(['--color-text-primary', '--color-text-secondary', '--color-text-tertiary'])('%s reads on every panel surface', (name) => {
      for (const bg of panels) expect(contrast(t[name], bg), `${name} on ${bg}`).toBeGreaterThanOrEqual(AA);
    });
    it('text laid straight on the canvas reads', () => {
      for (const name of ['--color-text-primary', '--color-text-secondary', '--color-text-tertiary'])
        for (const bg of canvas) expect(contrast(t[name], bg), `${name} on ${bg}`).toBeGreaterThanOrEqual(AA);
    });
    it('accent text reads on the panels', () => {
      for (const bg of panels) expect(contrast(t['--color-accent-text'], bg), `on ${bg}`).toBeGreaterThanOrEqual(AA);
    });
    it('the text on an accent fill reads', () => {
      for (const fill of fills) expect(contrast(t['--color-on-accent'], t[fill]), fill).toBeGreaterThanOrEqual(AA);
    });
    it('message text reads on both bubbles, and the bubbles stand out', () => {
      for (const bg of [t['--color-msg-user'], t['--color-msg-agent']]) {
        for (const name of ['--color-text-primary', '--color-text-secondary', '--color-accent-text']) expect(contrast(t[name], bg), `${name} on ${bg}`).toBeGreaterThanOrEqual(AA);
        expect(bg).not.toEqual(t['--color-bg-base']);
      }
      expect(t['--color-msg-user']).not.toEqual(t['--color-msg-agent']);
    });
    it('status colours read on the panels', () => {
      for (const name of STATUS) for (const bg of panels.slice(0, 5)) expect(contrast(t[name], bg), `${name} on ${bg}`).toBeGreaterThanOrEqual(AA);
    });
  });
}

describe('standard look', () => {
  for (const theme of themes) {
    const t = standard(theme);
    // Text on the canvas of the standard look is measured on its plain colour; the slow glow is decoration.
    // The hover and pressed shades of the standard accent are measured only for presets, which are made to pass.
    check(`${theme} default`, t, [t['--color-canvas']], theme === 'dark' ? 0.9 : 0.92, ['--color-accent']);
    it(`${theme}: the status text colours of the presets start from tokens.css`, () => {
      for (const [name, color] of Object.entries(STATUS_TEXT[theme])) expect(rgb(color), name).toEqual(t[name]);
    });
    it(`${theme}: the window colour is the canvas of tokens.css`, () => {
      expect(DEFAULT_CANVAS[theme].toUpperCase()).toBe('#' + t['--color-canvas'].map((v) => v.toString(16).padStart(2, '0')).join('').toUpperCase());
    });
  }
});

describe('presets', () => {
  for (const seed of SEEDS) {
    const raw = tokens(seed, true) as Record<string, RGB>;
    const flat = Object.fromEntries(Object.entries(raw).filter(([, v]) => Array.isArray(v))) as Record<string, RGB>;
    check(`${seed.theme} ${seed.id}`, flat, canvasSamples(seed), seed.theme === 'dark' ? 0.9 : 0.92);
  }
});

describe('the set', () => {
  it('has two flat dark ones and a white, and 8 to 12 gradients for each theme', () => {
    const flatOf = (theme: Theme) => SEEDS.filter((s) => s.theme === theme && !s.stops).map((s) => s.id);
    expect(flatOf('dark')).toEqual(['black', 'graphite']);
    expect(flatOf('light')).toEqual(['white']);
    for (const theme of themes) {
      const gradients = SEEDS.filter((s) => s.theme === theme && s.stops).length;
      expect(gradients).toBeGreaterThanOrEqual(8);
      expect(gradients).toBeLessThanOrEqual(12);
    }
  });

  it('gives every preset its own look, not just another canvas', () => {
    for (const seed of SEEDS) {
      const t = tokens(seed) as Record<string, string>;
      for (const name of ['--color-canvas', '--color-bg-base', '--color-surface-1', '--color-border-default', '--color-text-primary', '--color-accent', '--material-island']) expect(t[name], `${seed.id} ${name}`).toBeTruthy();
    }
    const ids = SEEDS.map((s) => s.theme + s.id);
    expect(new Set(ids).size).toBe(ids.length);
    for (const theme of themes) expect(new Set(SEEDS.filter((s) => s.theme === theme).map((s) => s.canvas + s.island)).size).toBe(SEEDS.filter((s) => s.theme === theme).length);
  });

  it('keeps ids to plain lower case letters, as the boot script and the data attribute expect', () => {
    for (const id of SEEDS.map((s) => s.id)) expect(id).toMatch(/^[a-z]+$/);
    expect(DEFAULT_BG).toBe('default');
  });

  it('names every preset in the interface language files', () => {
    const names = en as unknown as Record<string, string>;
    for (const theme of themes) for (const id of backgroundsFor(theme)) expect(names[`appearance.bg.${id}`], id).toBeTruthy();
  });

  it('the generated stylesheet is current: run npm run gen:backgrounds', () => {
    expect(css('./styles/backgrounds.css')).toBe(renderCss());
  });

  it('the first-paint script reads the keys the app writes', () => {
    const boot = css('./boot.ts');
    expect(boot).toContain('`henia.bg.${theme}`');
    expect(boot).toContain("'henia.theme'");
    expect(BG_KEY('dark')).toBe('henia.bg.dark');
  });
});

describe('colours of the user\'s messages', () => {
  it('measures the standard look by the colours tokens.css has', () => {
    for (const theme of themes) for (const [name, value] of Object.entries(STANDARD_BUBBLE[theme])) expect(rgb(value), `${theme} ${name}`).toEqual(standard(theme)[name]);
  });
  for (const theme of themes) {
    it.each(backgroundsFor(theme))(`${theme} %s: seven quiet colours that read and differ`, (id) => {
      const seed = SEEDS.find((s) => s.theme === theme && s.id === id);
      const t = seed ? tokens(seed, true) as Record<string, RGB> : standard(theme);
      const colors = Object.entries(bubbleColors(theme, id));
      expect(colors).toHaveLength(7);
      colors.forEach(([name, c], i) => {
        for (const text of ['--color-text-primary', '--color-text-secondary', '--color-accent-text']) expect(contrast(t[text], c), `${text} on ${name}`).toBeGreaterThanOrEqual(AA);
        for (const other of [t['--color-msg-user'], t['--color-msg-agent'], t['--color-bg-base'], ...colors.slice(0, i).map(([, o]) => o)]) expect(distance(c, other), name).toBeGreaterThan(0.02);
        expect(en).toHaveProperty([`appearance.bubble.${name}`]);
      });
    });
  }
  it('is there before the first paint', () => {
    expect(css('./boot.ts')).toContain('`henia.msg.${theme}`');
    expect(BUBBLE_KEY('dark')).toBe('henia.msg.dark');
  });
});

describe('saved choice', () => {
  afterEach(() => vi.unstubAllGlobals());
  const store = (value: string | null) => vi.stubGlobal('localStorage', { getItem: (key: string) => (key === 'henia.bg.dark' ? value : null) });

  it('returns a known id', () => {
    store(JSON.stringify('aurora'));
    expect(readBackground('dark')).toBe('aurora');
  });
  it('keeps the standard look for anything else: nothing saved, an id of another theme, a broken value, no storage', () => {
    store(null);
    expect(readBackground('dark')).toBe(DEFAULT_BG);
    store(JSON.stringify('dawn'));
    expect(readBackground('dark')).toBe(DEFAULT_BG);
    store('{broken');
    expect(readBackground('dark')).toBe(DEFAULT_BG);
    vi.stubGlobal('localStorage', { getItem: () => { throw new Error('denied'); } });
    expect(readBackground('dark')).toBe(DEFAULT_BG);
  });
  it('knows which ids a theme offers, and the window colour of each', () => {
    expect(isBackground('dark', 'aurora')).toBe(true);
    expect(isBackground('light', 'aurora')).toBe(false);
    expect(canvasOf('dark', DEFAULT_BG)).toBe(DEFAULT_CANVAS.dark);
    expect(canvasOf('light', 'white')).toBe('#FFFFFF');
  });
});
