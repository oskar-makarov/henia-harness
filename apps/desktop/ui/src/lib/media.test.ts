import { beforeEach, describe, expect, it, vi } from 'vitest';
const request = vi.hoisted(() => vi.fn());
vi.mock('../transport', () => ({ transport: { request } }));
import { mediaBlob, MAX_MEDIA_BYTES, remoteVideoUrl } from './media';

beforeEach(() => { request.mockReset(); });
describe('session media bytes', () => {
  it('assembles bounded chunks through the session transport', async () => {
    const bytes = Buffer.alloc(256 * 1024 + 17, 42);
    request.mockImplementation(async (c) => ({ data: bytes.subarray(c.offset, c.offset + c.length).toString('base64'), total_size: bytes.length, mime: 'video/mp4' }));
    const blob = await mediaBlob('/office/clip.mp4', 'office-session');
    expect(blob.type).toBe('video/mp4');
    expect(Buffer.from(await blob.arrayBuffer())).toEqual(bytes);
    expect(request.mock.calls.map(([c]) => [c.session_id, c.offset, c.length])).toEqual([
      ['office-session', 0, 262144], ['office-session', 262144, 262144],
    ]);
  });
  it('rejects oversized, truncated and changing files', async () => {
    request.mockResolvedValue({ data: '', total_size: MAX_MEDIA_BYTES + 1, mime: 'video/mp4' });
    await expect(mediaBlob('/clip', 's')).rejects.toThrow('64');
    request.mockResolvedValue({ data: '', total_size: 3, mime: 'video/mp4' });
    await expect(mediaBlob('/clip', 's')).rejects.toThrow('фрагмент');
    request.mockResolvedValueOnce({ data: Buffer.alloc(262144).toString('base64'), total_size: 262145, mime: 'video/mp4' })
      .mockResolvedValueOnce({ data: '', total_size: 1, mime: 'video/mp4' });
    await expect(mediaBlob('/clip', 's')).rejects.toThrow('изменился');
  });
  it('preserves backend access errors and stops after cancellation', async () => {
    request.mockRejectedValueOnce(new Error('Session denied'));
    await expect(mediaBlob('/private', 's')).rejects.toThrow('Session denied');
    const controller = new AbortController();
    request.mockImplementationOnce(async () => { controller.abort(); return { data: '', total_size: 0, mime: 'video/mp4' }; });
    await expect(mediaBlob('/clip', 's', controller.signal)).rejects.toThrow();
    expect(request).toHaveBeenCalledTimes(2);
  });
  it('cancels a pending read when the viewer closes before the response arrives', async () => {
    const controller = new AbortController();
    let finish!: () => void;
    request.mockImplementationOnce((_command, options) => new Promise((resolve, reject) => {
      finish = () => resolve({ data: '', total_size: 0, mime: 'video/mp4' });
      options?.signal?.addEventListener('abort', () => reject(options.signal.reason), { once: true });
    }));
    const outcome = mediaBlob('/clip', 's', controller.signal).then(() => 'completed', () => 'cancelled');
    controller.abort(new Error('Viewer closed'));
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      const settled = await Promise.race([outcome, new Promise((resolve) => { timer = setTimeout(() => resolve('still pending'), 20); })]);
      expect(settled).toBe('cancelled');
    } finally {
      clearTimeout(timer);
      finish();
      await outcome;
    }
    expect(request).toHaveBeenCalledTimes(1);
  });
  it('allows only credential-free HTTP(S) video URLs', () => {
    expect(remoteVideoUrl('https://example.org/clip.mp4?token=x')).toContain('?token=x');
    for (const path of ['file:///secret.mp4', 'javascript:alert(1)', 'data:video/mp4,x', 'https://user:pass@example.org/v']) expect(remoteVideoUrl(path)).toBeNull();
  });
});
