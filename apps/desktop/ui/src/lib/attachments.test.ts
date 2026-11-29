import { afterEach, beforeEach, expect, it, vi } from 'vitest';
const request = vi.hoisted(() => vi.fn());
vi.mock('../transport', () => ({ remoteClient: true, transport: { request } }));
import { saveAttachment } from './attachments';

class Reader {
  static latest: Reader;
  result: string | null = null;
  error = new Error('read failed');
  onload: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onabort: (() => void) | null = null;
  readAsDataURL() { Reader.latest = this; }
  abort() { this.onabort?.(); }
  finish() { this.result = 'data:image/png;base64,YQ=='; this.onload?.(); }
}
const file = { name: 'clip.png', size: 1, type: 'image/png' } as File;
beforeEach(() => { request.mockReset(); vi.stubGlobal('FileReader', Reader); });
afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });

it('removing a file cancels its reader and the next attachment can complete', async () => {
  const controller = new AbortController();
  const first = saveAttachment('s', file, controller.signal);
  const rejected = expect(first).rejects.toMatchObject({ name: 'AbortError' });
  controller.abort();
  await rejected;
  expect(request).not.toHaveBeenCalled();
  request.mockResolvedValueOnce({ path: '/new.png' });
  const next = saveAttachment('s', file);
  Reader.latest.finish();
  await expect(next).resolves.toBe('/new.png');
  expect(request).toHaveBeenCalledWith(expect.objectContaining({ data: 'YQ==' }), expect.objectContaining({ timeoutMs: 60_000 }));
});

it('rejects an abandoned read rather than leaving its chip loading indefinitely', async () => {
  vi.useFakeTimers();
  const pending = saveAttachment('s', file);
  const rejected = expect(pending).rejects.toMatchObject({ name: 'AbortError' });
  await vi.advanceTimersByTimeAsync(60_000);
  await rejected;
  expect(request).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});

it('passes cancellation through after reading and propagates upload errors', async () => {
  const controller = new AbortController();
  request.mockRejectedValueOnce(new Error('connection lost'));
  const pending = saveAttachment('s', file, controller.signal);
  const rejected = expect(pending).rejects.toThrow('connection lost');
  Reader.latest.finish();
  await rejected;
  expect(request.mock.calls[0][1].signal).toBe(controller.signal);
});

it('rejects a phone attachment before encoding it if it exceeds the encrypted message limit', async () => {
  await expect(saveAttachment('session', { name: 'large.png', size: 10 * 1024 * 1024 + 1 } as File)).rejects.toThrow('10');
  expect(request).not.toHaveBeenCalled();
});
