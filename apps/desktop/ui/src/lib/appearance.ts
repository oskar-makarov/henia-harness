// The background chosen for each theme: kept in this computer's storage, painted at once, no restart.
// The dark and the light theme remember their own choice, as their presets differ.
import { create } from 'zustand';
import { isDesktop } from '../transport';
import { BG_KEY, canvasOf, DEFAULT_BG, isBackground, readBackground, type Theme } from './backgrounds';

export const useBackground = create<Record<Theme, string>>(() => ({ dark: readBackground('dark'), light: readBackground('light') }));

const themeOf = (root: HTMLElement): Theme => (root.dataset.theme === 'light' ? 'light' : 'dark');

/** A page inside a frame (an Office space) takes its theme from the host and keeps the standard palette. */
const framed = () => typeof window !== 'undefined' && window.parent !== window;

/** Sets data-bg on a document root; the standard look carries none, so only tokens.css rules. */
export function paintBackground(root: HTMLElement, theme: Theme, id = useBackground.getState()[theme]) {
  if (id === DEFAULT_BG || framed()) delete root.dataset.bg;
  else root.dataset.bg = id;
}

/** The colour behind the web view: it shows while a window is resized, so it follows the canvas. */
export async function syncWindowColor(theme: Theme, id = useBackground.getState()[theme]) {
  if (!isDesktop) return;
  try {
    const { getCurrentWebviewWindow } = await import('@tauri-apps/api/webviewWindow');
    await getCurrentWebviewWindow().setBackgroundColor(canvasOf(theme, id));
  } catch {
    // The window keeps the colour it has; only a resize edge shows it.
  }
}

/** The first paint: theme already set on the root, now its background and the window colour. */
export function startAppearance(root: HTMLElement = document.documentElement) {
  const theme = themeOf(root);
  paintBackground(root, theme);
  void syncWindowColor(theme);
}

let pending = 0;

/** Chooses a background for a theme; paints it at once when that theme is the one on screen. */
export function setBackground(theme: Theme, id: string) {
  if (!isBackground(theme, id)) return;
  try {
    localStorage.setItem(BG_KEY(theme), JSON.stringify(id));
  } catch {
    // Storage may be unavailable, the choice then lives for this run only.
  }
  useBackground.setState({ [theme]: id });
  const root = document.documentElement;
  if (themeOf(root) !== theme) return;
  // No transitions while the palette swaps, as when the theme does: nothing slides from the old colours.
  root.setAttribute('data-theme-changing', '');
  paintBackground(root, theme, id);
  cancelAnimationFrame(pending);
  pending = requestAnimationFrame(() => (pending = requestAnimationFrame(() => root.removeAttribute('data-theme-changing'))));
  void syncWindowColor(theme, id);
}
