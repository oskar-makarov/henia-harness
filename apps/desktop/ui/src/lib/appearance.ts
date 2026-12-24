// The background chosen for each theme: kept in this computer's storage, painted at once, no restart.
// The dark and the light theme remember their own choice, as their presets differ.
//
// By default every space (the local one and each Office space) looks the same: the choice below is
// shared. With "same in all spaces" off, each Office space keeps a look of its own (theme and the
// background of each theme) under `henia.look.<space>`; the local space keeps the keys it always had
// (`henia.theme`, `henia.bg.dark`, `henia.bg.light`), so nothing a user chose is lost by updating.
import { create } from 'zustand';
import { shell } from './shell';
import { BG_KEY, BUBBLE_KEY, canvasOf, DEFAULT_BG, DEFAULT_BUBBLE, isBackground, isBubble, readBackground, readBubble, type Theme } from './backgrounds';
import { useSpaceHistory } from './spaceClient';

export const useBackground = create<Record<Theme, string>>(() => ({ dark: readBackground('dark'), light: readBackground('light') }));

/** The colour of the user's own messages in each theme: a hue, painted in the shade of the background. */
export const useBubble = create<Record<Theme, string>>(() => ({ dark: readBubble('dark'), light: readBubble('light') }));

export const THEME_KEY = 'henia.theme';
export const SYNC_KEY = 'henia.appearance.sync';
export const LOOK_KEY = (space: string) => `henia.look.${space}`;
const THEMES: Theme[] = ['dark', 'light'];
const SPACE_ID = /^[\w-]{1,64}$/;

/** What one Office space keeps of its own; a missing part is the local space's. */
export interface Look { theme?: Theme; dark?: string; light?: string; bubbles?: Partial<Record<Theme, string>> }

const parse = (key: string): unknown => {
  try {
    return JSON.parse(globalThis.localStorage?.getItem(key) ?? 'null');
  } catch {
    return null;
  }
};
const save = (key: string, value: unknown) => {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Storage may be unavailable, the choice then lives for this run only.
  }
};

/** What is saved for a space: only parts this version knows, so a wrong value is dropped, never painted. */
export function readLook(space: string): Look {
  const raw = SPACE_ID.test(space) ? parse(LOOK_KEY(space)) : null;
  const look: Look = {};
  if (!raw || typeof raw !== 'object') return look;
  const data = raw as Record<string, unknown>;
  if (data.theme === 'dark' || data.theme === 'light') look.theme = data.theme;
  for (const theme of THEMES) if (isBackground(theme, data[theme])) look[theme] = data[theme] as string;
  const bubbles = data.bubbles as Record<string, unknown> | null | undefined;
  if (bubbles && typeof bubbles === 'object') for (const theme of THEMES) if (isBubble(bubbles[theme])) look.bubbles = { ...look.bubbles, [theme]: bubbles[theme] };
  return look;
}

function readLocalTheme(): Theme {
  const saved = parse(THEME_KEY);
  if (saved === 'dark' || saved === 'light') return saved;
  return globalThis.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
}

interface Appearance {
  /** One look for every space (the default). */
  sync: boolean;
  /** The Office space on screen, null for the local one. */
  scope: string | null;
  /** The local space's theme; its backgrounds are `useBackground`. */
  localTheme: Theme;
  /** Looks of Office spaces changed in this run; the rest are read from storage when asked. */
  looks: Record<string, Look>;
}
export const useAppearance = create<Appearance>(() => ({ sync: parse(SYNC_KEY) !== false, scope: null, localTheme: readLocalTheme(), looks: {} }));

const entry = (space: string): Look => useAppearance.getState().looks[space] ?? readLook(space);

/** A page inside a frame (an Office space) is painted from what its host sends, never from its own storage. */
const framed = () => typeof window !== 'undefined' && window.parent !== window;

/** The look a space shows: its own when the spaces are not shared, else the local one. */
export function lookOf(scope: string | null) {
  const { sync, localTheme } = useAppearance.getState();
  const local = useBackground.getState();
  const own = scope && !sync && SPACE_ID.test(scope) ? entry(scope) : null;
  const theme = own?.theme ?? localTheme;
  const backgrounds: Record<Theme, string> = { dark: own?.dark ?? local.dark, light: own?.light ?? local.light };
  const bubbles: Record<Theme, string> = { ...useBubble.getState(), ...own?.bubbles };
  return { theme, backgrounds, background: backgrounds[theme], bubbles, bubble: bubbles[theme] };
}

/** Whose look this window paints: the Office space on screen when spaces are not shared, else the local one. */
export const effectiveScope = (): string | null => {
  const { sync, scope } = useAppearance.getState();
  return framed() || sync ? null : scope;
};

/** The background of a theme as this page paints it. A framed page takes the host's, and only an id it knows. */
export function currentBackground(theme: Theme): string {
  if (framed()) {
    const id = useSpaceHistory.getState().backgrounds?.[theme];
    return isBackground(theme, id) ? id : DEFAULT_BG;
  }
  return lookOf(effectiveScope()).backgrounds[theme];
}

/** The message colour of a theme as this page paints it; a framed page takes the host's. */
export function currentBubble(theme: Theme): string {
  if (framed()) return useSpaceHistory.getState().bubbles?.[theme] ?? DEFAULT_BUBBLE;
  return lookOf(effectiveScope()).bubbles[theme];
}

const themeOf = (root: HTMLElement): Theme => (root.dataset.theme === 'light' ? 'light' : 'dark');

/** Sets data-bg and data-msg on a document root; the standard look carries none, so only tokens.css rules. */
export function paintBackground(root: HTMLElement, theme: Theme, id = currentBackground(theme), bubble = currentBubble(theme)) {
  if (id === DEFAULT_BG) delete root.dataset.bg;
  else root.dataset.bg = id;
  if (bubble === DEFAULT_BUBBLE) delete root.dataset.msg;
  else root.dataset.msg = bubble;
}

/**
 * The colour of the window itself, behind the web view: it shows while a window is resized and in the
 * window's frame (the pixel a maximized window leaves for an auto-hiding taskbar), so it follows the canvas.
 */
export async function syncWindowColor(theme: Theme, id = currentBackground(theme)) {
  if (!shell || framed()) return;
  const rgb = Number.parseInt(canvasOf(theme, id).slice(1), 16);
  try {
    await shell.windowColor((rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255);
  } catch {
    // The window keeps the colour it has; only a resize edge shows it.
  }
}

/** The first paint: theme already set on the root, now its background and the window colour. */
export function startAppearance(root: HTMLElement = document.documentElement) {
  const theme = themeOf(root);
  paintBackground(root, theme);
  void syncWindowColor(theme);
  // A page in a frame repaints when its host sends another background.
  if (framed()) useSpaceHistory.subscribe((state, previous) => { if (state.backgrounds !== previous.backgrounds || state.bubbles !== previous.bubbles) paintBackground(root, themeOf(root)); });
}

let pending = 0;

/** Chooses a background of a theme for a space (this window's own by default); paints it at once when it is on screen. */
export function setBackground(theme: Theme, id: string, scope: string | null = effectiveScope()) {
  if (!isBackground(theme, id)) return;
  if (scope === null) {
    save(BG_KEY(theme), id);
    useBackground.setState({ [theme]: id });
  } else updateLook(scope, { [theme]: id });
  const root = document.documentElement;
  if (scope !== effectiveScope() || themeOf(root) !== theme) return;
  // No transitions while the palette swaps, as when the theme does: nothing slides from the old colours.
  root.setAttribute('data-theme-changing', '');
  paintBackground(root, theme, id);
  cancelAnimationFrame(pending);
  pending = requestAnimationFrame(() => (pending = requestAnimationFrame(() => root.removeAttribute('data-theme-changing'))));
  void syncWindowColor(theme, id);
}

/** Chooses the message colour of a theme for a space; paints it at once when it is on screen. */
export function setBubble(theme: Theme, id: string, scope: string | null = effectiveScope()) {
  if (!isBubble(id)) return;
  if (scope === null) {
    save(BUBBLE_KEY(theme), id);
    useBubble.setState({ [theme]: id });
  } else updateLook(scope, { bubbles: { ...lookOf(scope).bubbles, [theme]: id } });
  const root = document.documentElement;
  if (scope === effectiveScope() && themeOf(root) === theme) paintBackground(root, theme);
}

function updateLook(space: string, patch: Look) {
  if (!SPACE_ID.test(space)) return;
  const next = { ...entry(space), ...patch };
  save(LOOK_KEY(space), next);
  useAppearance.setState((s) => ({ looks: { ...s.looks, [space]: next } }));
}

/** Remembers the theme of a space (null is the local one). It does not repaint anything. */
export function saveTheme(scope: string | null, theme: Theme) {
  if (scope === null) {
    save(THEME_KEY, theme);
    useAppearance.setState({ localTheme: theme });
  } else updateLook(scope, { theme });
}

/** Tells which Office space is on screen (null: the local one). */
export function setScope(scope: string | null) {
  const next = scope && SPACE_ID.test(scope) ? scope : null;
  if (useAppearance.getState().scope !== next) useAppearance.setState({ scope: next });
}

/** Switches between one look for all spaces and a look for each. Turning it off starts every known space from the look it has now, so nothing changes on screen. */
export function setSync(sync: boolean, spaces: string[] = []) {
  if (!sync) {
    const { localTheme, looks } = useAppearance.getState();
    const local = useBackground.getState();
    for (const id of spaces) {
      if (!SPACE_ID.test(id) || looks[id] || parse(LOOK_KEY(id)) !== null) continue;
      updateLook(id, { theme: localTheme, dark: local.dark, light: local.light, bubbles: useBubble.getState() });
    }
  }
  save(SYNC_KEY, sync);
  useAppearance.setState({ sync });
}
