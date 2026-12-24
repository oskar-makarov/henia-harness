// Runs first, from the page head: sets the theme and the background on <html> before anything
// else loads, so the window never paints the standard look for a moment. The app sets the same
// again when it starts. Reads the keys of lib/appearance.ts and store.ts without importing them.
const stored = (key: string): unknown => {
  try {
    return JSON.parse(localStorage.getItem(key) ?? 'null');
  } catch {
    return null;
  }
};
const label = (globalThis as { __TAURI_INTERNALS__?: { metadata?: { currentWindow?: { label?: string } } } }).__TAURI_INTERNALS__?.metadata?.currentWindow?.label;
// The Quick Entry window and a page inside a frame (an Office space) keep their own look: the frame follows the host's theme.
if (!new URLSearchParams(location.search).has('quick') && label !== 'quick' && window.parent === window) {
  const saved = stored('henia.theme');
  const theme = saved === 'light' || saved === 'dark' ? saved : matchMedia('(prefers-color-scheme: light)').matches ? 'light' : 'dark';
  const root = document.documentElement;
  root.dataset.theme = theme;
  const background = stored(`henia.bg.${theme}`);
  if (typeof background === 'string' && /^[a-z]+$/.test(background) && background !== 'default') root.dataset.bg = background;
  const bubble = stored(`henia.msg.${theme}`);
  if (typeof bubble === 'string' && /^[a-z]+$/.test(bubble) && bubble !== 'default') root.dataset.msg = bubble;
}
