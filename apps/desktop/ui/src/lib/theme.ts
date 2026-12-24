import { currentBackground, currentBubble, lookOf, paintBackground, syncWindowColor } from './appearance';
import { DEFAULT_BG, DEFAULT_BUBBLE, type Theme } from './backgrounds';

const pending = new WeakMap<Document, number>();

/** Paints a document's theme and, unless it is null, its background; nothing slides from the old colours meanwhile. */
function paint(doc: Document, theme: Theme, background: string | null, bubble: string = DEFAULT_BUBBLE) {
  const root = doc.documentElement, view = doc.defaultView;
  if (!view) return;
  if (root.dataset.theme === theme && (background === null || ((root.dataset.bg ?? DEFAULT_BG) === background && (root.dataset.msg ?? DEFAULT_BUBBLE) === bubble))) return;
  const previous = pending.get(doc);
  if (previous !== undefined) view.cancelAnimationFrame(previous);
  root.setAttribute('data-theme-changing', '');
  root.dataset.theme = theme;
  if (background !== null) paintBackground(root, theme, background, bubble);
  pending.set(doc, view.requestAnimationFrame(() => {
    pending.set(doc, view.requestAnimationFrame(() => {
      root.removeAttribute('data-theme-changing');
      pending.delete(doc);
    }));
  }));
}

/** Paints the Office pages open in this window, each with its own look (the shared one unless spaces are told apart). */
export function paintFrames(host: Document = document) {
  for (const frame of host.querySelectorAll<HTMLIFrameElement>('.space-runtime iframe')) {
    try {
      if (!frame.contentDocument) continue;
      const look = lookOf(frame.dataset.space ?? null);
      paint(frame.contentDocument, look.theme, look.background, look.bubble);
    } catch { /* A frame may be navigating. */ }
  }
}

/** Paint the shared UI together, before React work or cross-frame messages. */
export function applyTheme(theme: Theme, embedded = false) {
  if (typeof document === 'undefined') return;
  if (embedded) {
    // A page in a frame: its own look at once, and the host's theme; the host paints the rest when it is told.
    let host: Document | null = null;
    try { host = parent.document; } catch { /* Standalone fallback. */ }
    paint(document, theme, currentBackground(theme), currentBubble(theme));
    if (host) paint(host, theme, null);
    return;
  }
  paint(document, theme, currentBackground(theme), currentBubble(theme));
  void syncWindowColor(theme);
  paintFrames();
}
