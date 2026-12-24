// Links open in the browser of the computer the user sits at, never on a server.
import { remoteClient } from '../transport';
import { shell } from './shell';
import { spaceClient, tellSpaceHost } from './spaceClient';

/** Only web addresses leave the app. */
export function webLink(value: unknown): string | null {
  if (typeof value !== 'string' || value.length > 8192) return null;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' || url.protocol === 'http:' ? url.href : null;
  } catch {
    return null;
  }
}

export async function openLink(value: string): Promise<void> {
  const url = webLink(value);
  if (!url) return;
  // The page of an Office space has no window of its own: the window around it opens the link.
  if (spaceClient && !remoteClient) tellSpaceHost('link', { url });
  else if (shell) await shell.openUrl(url);
  else window.open(url, '_blank', 'noopener');
}

/** The desktop window drops a link that wants a new tab, so a click is answered here. A
 *  browser opens it well enough itself. */
export function followLinks(): void {
  if (!shell && (!spaceClient || remoteClient)) return;
  const follow = (event: MouseEvent) => {
    if (event.defaultPrevented || event.button > 1) return;
    const link = event.target instanceof Element ? event.target.closest('a[href]') : null;
    const url = link && webLink(link.getAttribute('href'));
    if (!url) return;
    event.preventDefault();
    void openLink(url).catch(() => undefined);
  };
  document.addEventListener('click', follow);
  // The middle button.
  document.addEventListener('auxclick', follow);
}
