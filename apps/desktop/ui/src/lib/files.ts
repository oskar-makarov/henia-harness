// Изображения читаются только для видимых потребителей; незавершённые чтения не входят в LRU.
import { useEffect, useState } from 'react';
import { isDesktop, transport } from '../transport';
import { demoImages as demo } from './demoImages';
const cache = new Map<string, string>();
const MAX_CACHE_BYTES = 32 * 1024 * 1024;
const MAX_CACHE_ITEMS = 16;
const READ_TIMEOUT = 15_000;
let cacheBytes = 0;
let readers = 0;
type Job = {
  key: string; priority: boolean; running: boolean; controller: AbortController;
  load: (signal: AbortSignal) => Promise<string | null>;
  consumers: Set<(url: string | null) => void>;
};
const pending = new Map<string, Job>();
const waiting: Job[] = [];

function remember(key: string, url: string) {
  cacheBytes -= (cache.get(key)?.length ?? 0) * 2;
  cache.delete(key);
  cache.set(key, url);
  cacheBytes += url.length * 2;
  while (cache.size > MAX_CACHE_ITEMS || cacheBytes > MAX_CACHE_BYTES) {
    const [oldest, value] = cache.entries().next().value!;
    cache.delete(oldest); cacheBytes -= value.length * 2;
  }
}

function pump() {
  while (readers < 2 && waiting.length) {
    const job = waiting.shift()!;
    job.running = true; readers++;
    let done = false;
    const finish = (url: string | null) => {
      if (done) return;
      done = true;
      clearTimeout(timer);
      job.controller.signal.removeEventListener('abort', abort);
      pending.delete(job.key);
      if (url !== null && !job.controller.signal.aborted) remember(job.key, url);
      for (const consumer of job.consumers) consumer(url);
      job.consumers.clear(); readers--;
      pump();
    };
    const abort = () => finish(null);
    const timer = setTimeout(() => job.controller.abort(), READ_TIMEOUT);
    job.controller.signal.addEventListener('abort', abort, { once: true });
    try { void job.load(job.controller.signal).then(finish, () => finish(null)); }
    catch { finish(null); }
  }
}

/** Abort снимает только этого потребителя; общее чтение сохраняется для остальных. */
export async function imageUrl(path: string, owner?: string | null, options: { signal?: AbortSignal; priority?: boolean } = {}): Promise<string | null> {
  if (options.signal?.aborted) return null;
  if (demo.has(path)) return demo.get(path)!;
  const sessionId = owner ?? (await import('../state/store')).useApp.getState().activeId;
  if (options.signal?.aborted || (!isDesktop && !sessionId)) return null;
  const key = `${sessionId ?? 'desktop'}:${path}`;
  const hit = cache.get(key);
  if (hit !== undefined) {
    cache.delete(key); cache.set(key, hit);
    return hit;
  }
  let job = pending.get(key);
  if (!job) {
    job = { key, priority: !!options.priority, running: false, controller: new AbortController(), consumers: new Set(),
      load: (signal) => !sessionId && isDesktop
        ? import('@tauri-apps/api/core').then((m) => signal.aborted ? null : m.invoke<string>('read_image', { path }))
        : transport.request({ type: 'ReadImage', session_id: sessionId!, path }, { signal, timeoutMs: READ_TIMEOUT }).then((r) => r.data_url),
    };
    pending.set(key, job);
    if (job.priority) waiting.unshift(job); else waiting.push(job);
  } else if (options.priority && !job.priority && !job.running) {
    job.priority = true;
    waiting.splice(waiting.indexOf(job), 1); waiting.unshift(job);
  }
  const shared = job;
  return new Promise((resolve) => {
    const deliver = (url: string | null) => { options.signal?.removeEventListener('abort', cancel); resolve(url); };
    const cancel = () => {
      shared.consumers.delete(deliver);
      deliver(null);
      if (shared.consumers.size) return;
      // Backend work already sent cannot be cancelled by releasing its consumer.
      if (!shared.running) { waiting.splice(waiting.indexOf(shared), 1); pending.delete(key); }
    };
    shared.consumers.add(deliver);
    options.signal?.addEventListener('abort', cancel, { once: true });
    pump();
  });
}

/** Видимость пересчитывается и при уходе из viewport, чтобы освободить URL в React state. */
export function useNearViewport(foreground = false) {
  const [node, observe] = useState<Element | null>(null);
  const [visible, setVisible] = useState(false);
  useEffect(() => {
    if (foreground || !node) return;
    // The margin counts only against an explicit root: with the page as root a picture in a
    // scrolling feed loads once it is actually in view, grows from its placeholder at the edge,
    // and the browser's scroll anchoring then pushes a feed that is scrolled up back down.
    const observer = new IntersectionObserver(([entry]) => setVisible(entry.isIntersecting), { root: typeof node.closest === 'function' ? node.closest('.feed') : null, rootMargin: '1600px 0px' });
    observer.observe(node);
    return () => observer.disconnect();
  }, [node, foreground]);
  return { observe, visible: foreground || visible };
}

/** undefined означает загрузку; offscreen state не удерживает DataURL. */
export function useImage(path: string | null, sessionId?: string | null, options: { enabled?: boolean; priority?: boolean } = {}): string | null | undefined {
  const enabled = options.enabled !== false, priority = !!options.priority;
  const key = `${sessionId}:${path}`;
  const [got, setGot] = useState<{ key: string; url: string | null } | null>(null);
  if (got !== null && (!path || !enabled || got.key !== key)) setGot(null);
  useEffect(() => {
    if (!path || !enabled) return;
    const controller = new AbortController();
    void imageUrl(path, sessionId, { signal: controller.signal, priority }).then((url) => {
      if (!controller.signal.aborted) setGot({ key, url });
    });
    return () => controller.abort();
  }, [path, sessionId, key, enabled, priority]);
  if (!path) return null;
  return enabled && got?.key === key ? got.url : undefined;
}

/** The MIME type of a base64 frame from its first bytes: browser frames are JPEG. */
export function frameUrl(base64: string): string {
  const mime = base64.startsWith('iVBOR') ? 'image/png' : base64.startsWith('PHN2') || base64.startsWith('PD94') ? 'image/svg+xml' : 'image/jpeg';
  return `data:${mime};base64,${base64}`;
}

/** A picture as PNG, the only image type every clipboard takes. */
async function pngOf(url: string): Promise<Blob> {
  const image = new Image();
  image.src = url;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = image.naturalWidth;
  canvas.height = image.naturalHeight;
  canvas.getContext('2d')!.drawImage(image, 0, 0);
  return new Promise((resolve, reject) => canvas.toBlob((blob) => blob ? resolve(blob) : reject(new Error('PNG')), 'image/png'));
}

/** Puts the picture itself on the clipboard. The promise goes into the item: WebKit allows
 *  the write only when it starts within the click. */
export function copyImage(path: string, sessionId?: string | null): Promise<void> {
  const png = imageUrl(path, sessionId, { priority: true }).then((url) => {
    if (!url) throw new Error(path);
    return pngOf(url);
  });
  return navigator.clipboard.write([new ClipboardItem({ 'image/png': png })]);
}
