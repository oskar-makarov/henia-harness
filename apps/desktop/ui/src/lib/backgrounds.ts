// Ready-made backgrounds. A background is not a picture under the old look: each preset owns a
// full set of surface, text, border and accent tokens, so panels, the sidebar, cards and the
// input field follow it. The presets are written here as a few seeds; `tokensOf` derives every
// token from them and keeps the text readable (WCAG AA) by construction. The stylesheet
// `styles/backgrounds.css` is generated from this file (`npm run gen:backgrounds`) so it is
// there before the first paint, and a test keeps the two in step and measures the contrast.
//
// This file has no imports and only type syntax that Node can strip, so the generator runs it as it is.

export type Theme = 'dark' | 'light';
export type RGB = [number, number, number];

/** What a preset is made of. `stops` set makes it a gradient; without them it is one flat colour. */
export interface Seed {
  id: string;
  theme: Theme;
  /** The canvas under the islands. For a gradient, the middle of it (the window colour). */
  canvas: string;
  /** The body colour of panels. */
  island: string;
  /** The text colour; every other text colour is made from it and the island. */
  ink: string;
  accent: string;
  /** Three colours of the canvas gradient, top left to bottom right. */
  stops?: [string, string, string];
}

/** The look the app has always had: its tokens live in tokens.css, a preset here only names it. */
export const DEFAULT_BG = 'default';
/** The window colour of the standard look, as tokens.css has it. */
export const DEFAULT_CANVAS: Record<Theme, string> = { dark: '#090B08', light: '#D9D3C7' };

/** The status colours of the text, as tokens.css has them; a preset moves them just enough to read on its panels. */
export const STATUS_TEXT: Record<Theme, Record<string, string>> = {
  dark: { '--color-success-text': '#86B37E', '--color-danger-text': '#F07F8E', '--color-info-text': '#8BB7D8' },
  light: { '--color-success-text': '#30682C', '--color-danger-text': '#B4324A', '--color-info-text': '#2F6690' },
};

const OCHRE_DARK = '#D4A44E';
const OCHRE_LIGHT = '#C08A2B';

export const SEEDS: Seed[] = [
  // Dark: two flat colours, then gradients.
  { id: 'black', theme: 'dark', canvas: '#0A0A0B', island: '#151517', ink: '#EDEDEE', accent: OCHRE_DARK },
  { id: 'graphite', theme: 'dark', canvas: '#1B1C1F', island: '#26272B', ink: '#ECECED', accent: OCHRE_DARK },
  { id: 'aurora', theme: 'dark', canvas: '#0F3B3E', island: '#111D25', ink: '#E8F1F0', accent: '#5FD1C0', stops: ['#0B1F2A', '#0F3B3E', '#2A2250'] },
  { id: 'ocean', theme: 'dark', canvas: '#0C2E55', island: '#0E1A2C', ink: '#E9EFF7', accent: '#6FB7F2', stops: ['#08162B', '#0C2E55', '#0B4A62'] },
  { id: 'ember', theme: 'dark', canvas: '#4A1A10', island: '#201412', ink: '#F3ECE6', accent: '#F0A04B', stops: ['#2A0F0B', '#4A1A10', '#3B2410'] },
  { id: 'forest', theme: 'dark', canvas: '#123A22', island: '#111B15', ink: '#E9F0EA', accent: '#8FD18A', stops: ['#0B1D12', '#123A22', '#1D3B2B'] },
  { id: 'dusk', theme: 'dark', canvas: '#3A1650', island: '#1A1227', ink: '#F0EAF5', accent: '#D79CF0', stops: ['#1A1038', '#3A1650', '#52204A'] },
  { id: 'garnet', theme: 'dark', canvas: '#4A1630', island: '#201116', ink: '#F5ECEE', accent: '#F28BA8', stops: ['#2B0E1A', '#4A1630', '#3A1A3F'] },
  { id: 'steel', theme: 'dark', canvas: '#1F2A36', island: '#171C23', ink: '#E8ECF1', accent: '#8FB4D9', stops: ['#12161C', '#1F2A36', '#2B3A4A'] },
  { id: 'midnight', theme: 'dark', canvas: '#14183A', island: '#0F1124', ink: '#E9EAF6', accent: '#9AA7FF', stops: ['#0A0C1E', '#14183A', '#0A0A14'] },
  // Light: pure white, then gradients.
  { id: 'white', theme: 'light', canvas: '#FFFFFF', island: '#FFFFFF', ink: '#1A1A1A', accent: OCHRE_LIGHT },
  { id: 'dawn', theme: 'light', canvas: '#FFD0DD', island: '#FFFBF8', ink: '#2A2124', accent: '#D4673A', stops: ['#FFE3D3', '#FFD0DD', '#F3D2F2'] },
  { id: 'sky', theme: 'light', canvas: '#E4E3FF', island: '#FBFCFF', ink: '#1E2433', accent: '#3D7FE0', stops: ['#D9ECFF', '#E4E3FF', '#F3E6FF'] },
  { id: 'mint', theme: 'light', canvas: '#D7F0F3', island: '#FAFEFC', ink: '#17302A', accent: '#1F9D78', stops: ['#D4F3E4', '#D7F0F3', '#E3F5D9'] },
  { id: 'lilac', theme: 'light', canvas: '#F3DCF2', island: '#FDFBFF', ink: '#2A2236', accent: '#8A5BDB', stops: ['#E8DDFB', '#F3DCF2', '#DCE4FB'] },
  { id: 'sand', theme: 'light', canvas: '#EFD9BC', island: '#FFFCF7', ink: '#2E2519', accent: '#B9772A', stops: ['#F5E8D3', '#EFD9BC', '#F7EDE0'] },
  { id: 'petal', theme: 'light', canvas: '#F9D3D9', island: '#FFFAFB', ink: '#34202A', accent: '#D6456F', stops: ['#FBDDE5', '#F9D3D9', '#FAE5D8'] },
  { id: 'citrus', theme: 'light', canvas: '#E8F3C2', island: '#FEFFFA', ink: '#27301A', accent: '#7C9A1B', stops: ['#F8F2C4', '#E8F3C2', '#D8EEC8'] },
  { id: 'frost', theme: 'light', canvas: '#D5E0EE', island: '#FBFCFE', ink: '#1D2532', accent: '#4C7DB5', stops: ['#E3EAF3', '#D5E0EE', '#E9EEF5'] },
];

/** The ids a theme offers, the standard look first. */
export const backgroundsFor = (theme: Theme): string[] => [DEFAULT_BG, ...SEEDS.filter((s) => s.theme === theme).map((s) => s.id)];
export const isBackground = (theme: Theme, id: unknown): id is string => typeof id === 'string' && backgroundsFor(theme).includes(id);
export const seedOf = (theme: Theme, id: string) => SEEDS.find((s) => s.theme === theme && s.id === id);
/** The colour behind the window's web view for a preset; shown while a window is resized. */
export const canvasOf = (theme: Theme, id: string): string => seedOf(theme, id)?.canvas ?? DEFAULT_CANVAS[theme];

export const BG_KEY = (theme: Theme) => `henia.bg.${theme}`;
/** The saved choice of a theme: an id this version knows, else the standard look. Never throws. */
export function readBackground(theme: Theme): string {
  try {
    const value: unknown = JSON.parse(globalThis.localStorage?.getItem(BG_KEY(theme)) ?? 'null');
    return isBackground(theme, value) ? value : DEFAULT_BG;
  } catch {
    return DEFAULT_BG;
  }
}

// ---------- Colour maths ----------

export const rgb = (hex: string): RGB => {
  const h = hex.replace('#', '');
  return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)) as RGB;
};
export const hex = (c: RGB) => '#' + c.map((v) => Math.round(Math.max(0, Math.min(255, v))).toString(16).padStart(2, '0')).join('').toUpperCase();
/** `t` of the way from a to b. */
export const mix = (a: RGB, b: RGB, t: number): RGB => [0, 1, 2].map((i) => a[i] + (b[i] - a[i]) * t) as RGB;
const rgba = (c: RGB, a: number) => `rgba(${c.map((v) => Math.round(v)).join(', ')}, ${a})`;
const WHITE: RGB = [255, 255, 255];
const BLACK: RGB = [0, 0, 0];

export function luminance(c: RGB): number {
  const [r, g, b] = c.map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
/** WCAG contrast ratio of two opaque colours, 1 to 21. */
export function contrast(a: RGB, b: RGB): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
}

/** Moves a colour toward white or black, in small steps, until it reads on all of `on`. */
function ensure(color: RGB, on: RGB[], min: number, toward: RGB): RGB {
  for (let t = 0; t <= 1.0001; t += 0.02) {
    const c = mix(color, toward, t);
    if (on.every((bg) => contrast(c, bg) >= min)) return c;
  }
  return toward;
}

// ---------- Derived tokens ----------

/** Share of the island colour in the translucent panel material; the canvas shows through the rest. */
const ISLAND_ALPHA = { dark: 0.9, light: 0.92 } as const;
/** The radial highlight at the top left of a gradient canvas, as a share of the accent. */
const HIGHLIGHT = 0.16;

/** The canvas samples: every gradient stop and the highlight laid over the first. */
export function canvasSamples(seed: Seed): RGB[] {
  if (!seed.stops) return [rgb(seed.canvas)];
  const stops = seed.stops.map(rgb);
  return [...stops, mix(stops[0], rgb(seed.accent), HIGHLIGHT)];
}

type Derived = Record<string, RGB | string>;

/** Every token a preset sets. With `raw`, colours stay as numbers for the contrast test. */
export function tokens(seed: Seed, raw = false): Derived {
  const dark = seed.theme === 'dark';
  const C = rgb(seed.canvas), B = rgb(seed.island), I = rgb(seed.ink), A0 = rgb(seed.accent);
  const samples = canvasSamples(seed);
  const s1 = dark ? mix(B, I, 0.05) : mix(B, WHITE, 0.6);
  const s2 = dark ? mix(B, I, 0.1) : mix(B, I, 0.04);
  const s3 = dark ? mix(B, I, 0.16) : mix(B, I, 0.09);
  const sunken = mix(B, C, dark ? 0.55 : 0.2);
  const app = mix(B, C, dark ? 0.35 : 0.4);
  const field = dark ? mix(B, C, 0.4) : WHITE;
  const overlay = dark ? s2 : WHITE;
  const flat = [B, s1, s2, s3, sunken, app, field, overlay];
  // The island is translucent: its text sits on the island colour mixed with whatever the canvas is there.
  const lying = samples.map((c) => mix(c, B, ISLAND_ALPHA[seed.theme]));
  const readOn = [...flat, ...lying, ...samples];
  const toward = dark ? WHITE : BLACK;
  const secondary = ensure(mix(I, B, 0.22), readOn, 6, toward);
  const tertiary = ensure(mix(I, B, 0.3), readOn, 4.8, toward);
  const disabled = mix(I, B, 0.55);

  // The text on an accent fill: dark or white, whichever reads better; the fill itself moves a
  // little, lighter under dark text and darker under white, until the text reads on it and on its hover and pressed states.
  const darkInk: RGB = dark ? mix(B, BLACK, 0.55) : I;
  const hoverOf = (a: RGB) => (dark ? mix(a, WHITE, 0.12) : mix(a, BLACK, 0.08));
  const activeOf = (a: RGB) => (dark ? mix(a, BLACK, 0.1) : mix(a, BLACK, 0.16));
  const worst = (text: RGB, a: RGB) => Math.min(...[a, hoverOf(a), activeOf(a)].map((f) => contrast(text, f)));
  const onAccent = worst(darkInk, A0) >= worst(WHITE, A0) ? darkInk : WHITE;
  let A = A0;
  for (let i = 0; i < 40 && worst(onAccent, A) < 4.8; i++) A = mix(A, onAccent === WHITE ? BLACK : WHITE, 0.03);
  const accentHover = hoverOf(A);
  const accentActive = activeOf(A);
  const accentText = ensure(dark ? mix(A, WHITE, 0.1) : mix(A, BLACK, 0.3), [...flat, ...lying, mix(s1, A, 0.15)], 4.6, toward);

  // The user's messages carry the accent of the theme, as much of it as their text allows.
  let userBubble = s2;
  for (let share = dark ? 0.3 : 0.24; share > 0; share -= 0.02) {
    const c = mix(B, A, share);
    if (contrast(I, c) >= 7 && contrast(secondary, c) >= 4.6 && contrast(accentText, c) >= 4.5) { userBubble = c; break; }
  }

  const out: Derived = {
    '--color-canvas': C,
    '--color-bg-app': app,
    '--color-bg-base': B,
    '--color-bg-sunken': sunken,
    '--color-surface-1': s1,
    '--color-surface-2': s2,
    '--color-surface-3': s3,
    '--color-surface-overlay': overlay,
    '--color-msg-user': userBubble,
    '--color-msg-agent': dark ? s2 : mix(B, I, 0.065),
    '--color-field-bg': field,
    '--color-scrim': rgba(dark ? BLACK : I, dark ? 0.64 : 0.36),
    '--color-hover': rgba(I, dark ? 0.06 : 0.05),
    '--color-pressed': rgba(I, dark ? 0.11 : 0.1),
    '--color-selected': rgba(I, dark ? 0.09 : 0.08),
    '--color-text-primary': I,
    '--color-text-secondary': secondary,
    '--color-text-tertiary': tertiary,
    '--color-text-disabled': disabled,
    '--color-text-inverse': B,
    '--color-border-subtle': mix(B, I, 0.09),
    '--color-border-default': mix(B, I, dark ? 0.15 : 0.17),
    '--color-border-strong': mix(B, I, dark ? 0.27 : 0.33),
    '--color-accent': A,
    '--color-accent-hover': accentHover,
    '--color-accent-active': accentActive,
    '--color-accent-text': accentText,
    ...Object.fromEntries(Object.entries(STATUS_TEXT[seed.theme]).map(([name, color]) => [name, ensure(rgb(color), [...flat, ...lying], 4.6, toward)])),
    '--color-accent-subtle': rgba(A, dark ? 0.13 : 0.15),
    '--color-accent-border': rgba(dark ? A : mix(A, BLACK, 0.2), dark ? 0.42 : 0.5),
    '--color-on-accent': onAccent,
    '--color-on-accent-wash': rgba(onAccent, 0.16),
    '--color-focus-ring': rgba(A, 0.45),
    '--material-island': rgba(B, ISLAND_ALPHA[seed.theme]),
    '--material-bar': rgba(B, dark ? 0.72 : 0.8),
    '--material-popover': rgba(dark ? s2 : WHITE, dark ? 0.8 : 0.86),
    '--color-separator': rgba(I, dark ? 0.12 : 0.14),
    '--color-fill': rgba(I, dark ? 0.09 : 0.06),
    '--color-fill-hover': rgba(I, dark ? 0.14 : 0.1),
    '--color-fill-active': rgba(I, dark ? 0.19 : 0.14),
    // The preset is the canvas: the slow glows of the standard look are off.
    '--color-canvas-glow-1': 'transparent',
    '--color-canvas-glow-2': 'transparent',
    '--color-canvas-glow-3': 'transparent',
  };
  if (raw) return out;
  const text: Derived = {};
  for (const [name, value] of Object.entries(out)) text[name] = typeof value === 'string' ? value : hex(value);
  // Translucent values keep their rgba form above; flat colours become hex here.
  if (seed.stops) {
    const [a, b, c] = seed.stops;
    text['--canvas-image'] = `radial-gradient(120% 90% at 8% 0%, ${rgba(A, HIGHLIGHT)}, transparent 60%), linear-gradient(160deg, ${a}, ${b} 55%, ${c})`;
  }
  return text;
}

/** The generated stylesheet. */
export function renderCss(): string {
  const lines = [
    '/* Generated by scripts/gen-backgrounds.mjs from src/lib/backgrounds.ts. Do not edit by hand. */',
    '/* A background sets the whole palette of the window: it is chosen with data-bg on <html>. */',
    ':root{--canvas-image:none}',
  ];
  for (const seed of SEEDS) {
    const body = Object.entries(tokens(seed)).map(([k, v]) => `${k}:${v as string}`).join(';');
    lines.push(`[data-theme="${seed.theme}"][data-bg="${seed.id}"]{${body}}`);
  }
  // The message colour the user picked, in the shade of the background it lies on.
  for (const theme of ['dark', 'light'] as const) {
    for (const bg of backgroundsFor(theme)) {
      const on = bg === DEFAULT_BG ? ':not([data-bg])' : `[data-bg="${bg}"]`;
      for (const [id, color] of Object.entries(bubbleColors(theme, bg))) lines.push(`[data-theme="${theme}"]${on}[data-msg="${id}"]{--color-msg-user:${hex(color)}}`);
    }
  }
  lines.push('body,.win{background-color:var(--color-canvas);background-image:var(--canvas-image)}', '');
  return lines.join('\n');
}

// ---------- The colour of the user's own messages ----------

/** The background's own message colour. */
export const DEFAULT_BUBBLE = 'default';
/** Muted hues (OKLCH degrees, and how much colour each carries). Every background gets its own shade of each. */
const BUBBLE_HUES: Record<string, { hue: number; chroma: number }> = {
  sand: { hue: 80, chroma: 1 },
  clay: { hue: 40, chroma: 1 },
  rose: { hue: 5, chroma: 1 },
  lilac: { hue: 310, chroma: 1 },
  blue: { hue: 255, chroma: 1 },
  teal: { hue: 195, chroma: 0.9 },
  sage: { hue: 140, chroma: 0.9 },
  gray: { hue: 0, chroma: 0 },
};
export const isBubble = (id: unknown): id is string => typeof id === 'string' && (id === DEFAULT_BUBBLE || Object.hasOwn(BUBBLE_HUES, id));
export const BUBBLE_KEY = (theme: Theme) => `henia.msg.${theme}`;
/** The saved message colour of a theme, else the background's own. Never throws. */
export function readBubble(theme: Theme): string {
  try {
    const value: unknown = JSON.parse(globalThis.localStorage?.getItem(BUBBLE_KEY(theme)) ?? 'null');
    return isBubble(value) ? value : DEFAULT_BUBBLE;
  } catch {
    return DEFAULT_BUBBLE;
  }
}
/** Colour strength of a hue: quiet on purpose, a message must not shout over the answer. */
const BUBBLE_CHROMA = { dark: 0.05, light: 0.04 } as const;

/** The colours of the standard look a message is measured against, as tokens.css has them. */
export const STANDARD_BUBBLE: Record<Theme, Record<string, string>> = {
  dark: { '--color-bg-base': '#1A1D18', '--color-text-primary': '#ECE9E2', '--color-text-secondary': '#B6B7AB', '--color-accent-text': '#DDB05F', '--color-msg-user': '#4E4327', '--color-msg-agent': '#2A2F27' },
  light: { '--color-bg-base': '#F6F3EE', '--color-text-primary': '#22261F', '--color-text-secondary': '#53574D', '--color-accent-text': '#7A5810', '--color-msg-user': '#E9DABF', '--color-msg-agent': '#EAE5DC' },
};

type Lab = [number, number, number];
function oklab(c: RGB): Lab {
  const [r, g, b] = c.map((v) => { const s = v / 255; return s <= 0.04045 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4; });
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s, 1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s, 0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s];
}
function fromOklab([L, a, b]: Lab): RGB {
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s, -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s, -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s]
    .map((v) => { const x = Math.max(0, Math.min(1, v)); return Math.round(255 * (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055)); }) as RGB;
}
/** How different two colours look (OKLab distance). */
export const distance = (a: RGB, b: RGB): number => { const x = oklab(a), y = oklab(b); return Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]); };

function computeBubbles(theme: Theme, background: string): Record<string, RGB> {
  const seed = seedOf(theme, background);
  const all = seed ? tokens(seed, true) as Record<string, RGB> : Object.fromEntries(Object.entries(STANDARD_BUBBLE[theme]).map(([name, value]) => [name, rgb(value)])) as Record<string, RGB>;
  const base = all['--color-bg-base'], own = all['--color-msg-user'];
  const [baseL, baseA, baseB] = oklab(base);
  const ownL = oklab(own)[0];
  const reads = (c: RGB) => contrast(all['--color-text-primary'], c) >= 7 && contrast(all['--color-text-secondary'], c) >= 4.55 && contrast(all['--color-accent-text'], c) >= 4.55;
  const out: Record<string, RGB> = {};
  for (const [id, { hue, chroma }] of Object.entries(BUBBLE_HUES)) {
    const angle = hue * Math.PI / 180, strength = BUBBLE_CHROMA[theme] * chroma;
    // As light as the background's own message, with a trace of the panel's tint so it belongs there;
    // it moves toward the panel only as far as its text needs.
    const at = (t: number) => fromOklab([ownL + (baseL - ownL) * t, strength * Math.cos(angle) + baseA * 0.35, strength * Math.sin(angle) + baseB * 0.35]);
    let color = at(0);
    for (let t = 0; t < 0.9 && !reads(color); t += 0.03) color = at(t);
    out[id] = color;
  }
  // The hue the background already uses would be a second copy of its own colour: the closest one gives way.
  const [twin] = Object.keys(out).filter((id) => id !== 'gray').sort((a, b) => distance(out[a], own) - distance(out[b], own));
  delete out[twin];
  return out;
}

const bubbleCache = new Map<string, Record<string, RGB>>();
/** The message colours of a background, without its own one. */
export function bubbleColors(theme: Theme, background: string): Record<string, RGB> {
  const key = `${theme}:${background}`;
  const known = bubbleCache.get(key);
  if (known) return known;
  const made = computeBubbles(theme, background);
  bubbleCache.set(key, made);
  return made;
}

/** The choices a background offers, its own colour first. A hue that gave way is painted as the background's own. */
export const bubblesFor = (theme: Theme, background: string): string[] => [DEFAULT_BUBBLE, ...Object.keys(bubbleColors(theme, background))];
