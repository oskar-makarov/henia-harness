import { useEffect, useState } from 'react';
import { transport } from '../transport';
import { t } from '../i18n';

export const MAX_MEDIA_BYTES = 64 * 1024 * 1024;
const CHUNK = 256 * 1024;

/** Bytes come from the selected session's core, including Office and paired clients. */
export async function mediaBlob(path: string, sessionId: string, signal?: AbortSignal): Promise<Blob> {
  const parts: Uint8Array<ArrayBuffer>[] = [];
  let offset = 0;
  let total: number | undefined;
  let mime: string | undefined;
  do {
    signal?.throwIfAborted();
    const part = await transport.request({ type: 'ReadMedia', session_id: sessionId, path, offset, length: CHUNK }, { signal });
    signal?.throwIfAborted();
    if (!Number.isSafeInteger(part.total_size) || part.total_size < 0 || part.total_size > MAX_MEDIA_BYTES) throw new Error(t('media.tooLarge'));
    if (total !== undefined && (total !== part.total_size || mime !== part.mime)) throw new Error(t('media.changed'));
    total = part.total_size;
    mime = part.mime;
    if (part.data.length > Math.ceil(CHUNK / 3) * 4) throw new Error(t('media.chunkLarge'));
    const bytes = Uint8Array.from(atob(part.data), (c) => c.charCodeAt(0));
    if (bytes.length !== Math.min(CHUNK, total - offset)) throw new Error(t('media.chunkIncomplete'));
    parts.push(bytes);
    offset += bytes.length;
  } while (offset < total);
  return new Blob(parts, { type: mime });
}

export function remoteVideoUrl(path: string): string | null {
  try {
    const url = new URL(path);
    return ['https:', 'http:'].includes(url.protocol) && !url.username && !url.password ? url.href : null;
  } catch { return null; }
}

/** Object URLs are owned by this mounted player and released on session/path changes. */
export function useVideo(path: string, sessionId: string, load: boolean): { url?: string; error?: string } {
  const [state, setState] = useState<{ key: string; url?: string; error?: string }>();
  const key = `${sessionId}:${path}`;
  useEffect(() => {
    if (!load) return;
    const controller = new AbortController();
    let url: string | undefined;
    const direct = remoteVideoUrl(path);
    if (direct) return;
    void mediaBlob(path, sessionId, controller.signal).then((blob) => {
      if (controller.signal.aborted) return;
      url = URL.createObjectURL(blob);
      setState({ key, url });
    }).catch((e: unknown) => {
      if (!controller.signal.aborted) setState({ key, error: e instanceof Error ? e.message : String(e) });
    });
    return () => { controller.abort(); if (url) URL.revokeObjectURL(url); };
  }, [path, sessionId, load, key]);
  return load ? (remoteVideoUrl(path) ? { url: remoteVideoUrl(path)! } : state?.key === key ? state : {}) : {};
}
