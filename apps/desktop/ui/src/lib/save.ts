// Saving text the user asked for (an export, an artifact) and opening a page in the browser.
// In the app the shell asks where to save; in a browser the file is downloaded.
import { isDesktop } from '../transport';

const invoke = async <T>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

/** True when saved, false when the user cancelled the dialog. */
export async function saveText(name: string, contents: string, mime: string): Promise<boolean> {
  if (isDesktop) return invoke<boolean>('save_text_file', { name, contents });
  const url = URL.createObjectURL(new Blob([contents], { type: mime }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
  return true;
}

/** Writes the page to a temporary file and opens it in the default browser. */
export async function openHtmlInBrowser(name: string, html: string): Promise<void> {
  if (isDesktop) return invoke<void>('open_html_in_browser', { name, html });
  // Never as a blob page here: it would share the origin, and the storage, of this app.
  await saveText(name, html, 'text/html');
}
