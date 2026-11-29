import { remoteClient, transport } from '../transport';
import { t } from '../i18n';

/**
 * Attached files travel as a plain list at the end of the message, so every engine can read
 * them by path. The heading stays in English: it is part of what the model reads.
 */
const HEADING = 'Attached files:';

/** The message with its attached files listed at the end. */
export function withAttachments(text: string, paths: string[]): string {
  if (!paths.length) return text;
  const list = paths.map((p) => `- ${p}`).join('\n');
  return text.trim() ? `${text}\n\n${HEADING}\n${list}` : `${HEADING}\n${list}`;
}

/** Splits a sent message into its text and the files attached to it. */
export function splitAttachments(text: string): { text: string; files: string[] } {
  const at = text.lastIndexOf(HEADING);
  if (at < 0) return { text, files: [] };
  const lines = text.slice(at + HEADING.length).split('\n').filter((l) => l.trim());
  if (!lines.length || !lines.every((l) => l.startsWith('- '))) return { text, files: [] };
  return { text: text.slice(0, at).trimEnd(), files: lines.map((l) => l.slice(2).trim()) };
}

/** The file name of a path. */
export const fileName = (path: string) => path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path;

/** The content of a file in base64, without the data URL prefix. */
const base64 = (file: File, signal?: AbortSignal) =>
  new Promise<string>((resolve, reject) => {
    signal?.throwIfAborted();
    const reader = new FileReader();
    const abort = () => reader.abort();
    const timer = setTimeout(() => { reader.abort(); }, 60_000);
    const cleanup = () => { clearTimeout(timer); signal?.removeEventListener('abort', abort); };
    reader.onload = () => { cleanup(); resolve(String(reader.result).replace(/^data:[^,]*,/, '')); };
    reader.onerror = () => { cleanup(); reject(reader.error ?? new Error('The file could not be read.')); };
    reader.onabort = () => { cleanup(); reject(new DOMException('File reading cancelled.', 'AbortError')); };
    signal?.addEventListener('abort', abort, { once: true });
    try { reader.readAsDataURL(file); }
    catch (error) { cleanup(); reject(error); }
  });

/** Saves a picked, dropped or pasted file with the session and answers with its path. */
export async function saveAttachment(sessionId: string, file: File, signal?: AbortSignal): Promise<string> {
  // Noise transports at most 16 MB of JSON, including base64 and protocol overhead.
  const mb = remoteClient ? 10 : 25;
  if (file.size > mb * 1024 * 1024) throw new Error(t('composer.attachmentTooLarge', { name: file.name, mb }));
  // A pasted screenshot has no useful name of its own.
  const name = file.name && file.name !== 'image.png' ? file.name : `pasted-${Date.now()}.${file.type.split('/')[1] || 'png'}`;
  const r = await transport.request({ type: 'SaveAttachment', session_id: sessionId, name, data: await base64(file, signal) }, { signal, timeoutMs: 60_000 });
  return r.path;
}
