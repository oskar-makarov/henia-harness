import { paintBackground, syncWindowColor } from './appearance';

const pending = new WeakMap<Document, number>();

/** Paint the shared UI together, before React work or cross-frame messages. */
export function applyTheme(theme: 'dark' | 'light', embedded = false) {
  if (typeof document === 'undefined') return;
  let host = document;
  if (embedded) { try { host = parent.document; } catch { /* Standalone fallback. */ } }
  const documents = [host];
  for (const frame of host.querySelectorAll<HTMLIFrameElement>('.space-runtime iframe')) {
    try { if (frame.contentDocument) documents.push(frame.contentDocument); } catch { /* A frame may be navigating. */ }
  }
  for (const doc of documents) {
    const root = doc.documentElement, view = doc.defaultView;
    if (!view || root.dataset.theme === theme) continue;
    const previous = pending.get(doc);
    if (previous !== undefined) view.cancelAnimationFrame(previous);
    root.setAttribute('data-theme-changing', '');
    root.dataset.theme = theme;
    // The page's own background follows the theme; a frame inside it keeps the standard palette, as does a page that is itself in a frame.
    if (doc === host && !embedded) { paintBackground(root, theme); void syncWindowColor(theme); }
    pending.set(doc, view.requestAnimationFrame(() => {
      pending.set(doc, view.requestAnimationFrame(() => {
        root.removeAttribute('data-theme-changing');
        pending.delete(doc);
      }));
    }));
  }
}
