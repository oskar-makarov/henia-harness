import { afterEach, beforeEach, expect, it, vi } from 'vitest';

const request = vi.hoisted(() => vi.fn());
vi.mock('../transport', () => ({ isDesktop: false, transport: { request } }));
vi.mock('./demoImages', () => ({ demoImages: new Map() }));

beforeEach(() => { vi.resetModules(); request.mockReset(); });
afterEach(() => vi.useRealTimers());

it('deduplicates reads and evicts least recently used images', async () => {
  request.mockResolvedValue({ data_url: 'data:image/png;base64,AA==' });
  const { imageUrl } = await import('./files');
  await Promise.all([imageUrl('first.png', 's'), imageUrl('first.png', 's')]);
  expect(request).toHaveBeenCalledTimes(1);
  for (let n = 0; n < 16; n++) await imageUrl(`${n}.png`, 's');
  await imageUrl('15.png', 's');
  expect(request).toHaveBeenCalledTimes(17);
  await imageUrl('first.png', 's');
  expect(request).toHaveBeenCalledTimes(18);
});

it('bounds encoded image memory even below the item count limit', async () => {
  request.mockResolvedValue({ data_url: 'A'.repeat(3 * 1024 * 1024) });
  const { imageUrl } = await import('./files');
  for (let n = 0; n < 6; n++) await imageUrl(`${n}.png`, 's');
  await imageUrl('5.png', 's');
  expect(request).toHaveBeenCalledTimes(6);
  await imageUrl('0.png', 's');
  expect(request).toHaveBeenCalledTimes(7);
});

it('runs at most two image reads at once and releases slots after failures', async () => {
  const finish: ((value: { data_url: string }) => void)[] = [];
  request.mockImplementation(() => new Promise((resolve) => finish.push(resolve)));
  const { imageUrl } = await import('./files');
  const a = imageUrl('a.png', 's'), b = imageUrl('b.png', 's'), c = imageUrl('c.png', 's');
  expect(request).toHaveBeenCalledTimes(2);
  finish[0]({ data_url: 'a' });
  await a;
  expect(request).toHaveBeenCalledTimes(3);
  finish[1]({ data_url: 'b' }); finish[2]({ data_url: 'c' });
  await Promise.all([b, c]);
  request.mockRejectedValueOnce(new Error('gone')).mockResolvedValue({ data_url: 'retry' });
  expect(await imageUrl('missing.png', 's')).toBeNull();
  expect(await imageUrl('missing.png', 's')).toBe('retry');
});

it('releases hung slots after the bounded deadline even when the transport ignores abort', async () => {
  vi.useFakeTimers();
  request.mockImplementationOnce(() => new Promise(() => {})).mockImplementationOnce(() => new Promise(() => {}))
    .mockResolvedValue({ data_url: 'visible' });
  const { imageUrl } = await import('./files');
  const a = imageUrl('hung-a', 's'), b = imageUrl('hung-b', 's'), c = imageUrl('visible', 's');
  expect(request).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(15_000);
  expect(await Promise.all([a, b, c])).toEqual([null, null, 'visible']);
  expect(request.mock.calls[0][1].signal.aborted).toBe(true);
});

it('cancels queued consumers and prioritizes the viewer over background history', async () => {
  const finish: ((value: { data_url: string }) => void)[] = [];
  request.mockImplementation(() => new Promise((resolve) => finish.push(resolve)));
  const { imageUrl } = await import('./files');
  const a = imageUrl('a', 's'), b = imageUrl('b', 's');
  const controller = new AbortController();
  const cancelled = imageUrl('cancelled', 's', { signal: controller.signal });
  const background = imageUrl('background', 's');
  const foreground = imageUrl('viewer', 's', { priority: true });
  controller.abort();
  expect(await cancelled).toBeNull();
  finish[0]({ data_url: 'a' }); await a;
  expect(request.mock.calls[2][0].path).toBe('viewer');
  finish[1]({ data_url: 'b' }); await b;
  expect(request.mock.calls[3][0].path).toBe('background');
  finish[2]({ data_url: 'viewer' }); finish[3]({ data_url: 'background' });
  await Promise.all([foreground, background]);
  expect(request.mock.calls.some(([command]) => command.path === 'cancelled')).toBe(false);
});

it('holds running slots during repeated offscreen cancellation', async () => {
  const finish: ((value: { data_url: string }) => void)[] = [];
  request.mockImplementation(() => new Promise((resolve) => finish.push(resolve)));
  const { imageUrl } = await import('./files');
  for (let i = 0; i < 30; i++) {
    const controller = new AbortController();
    const result = imageUrl(`scroll-${i}`, 's', { signal: controller.signal });
    controller.abort();
    expect(await result).toBeNull();
  }
  const visible = imageUrl('visible', 's');
  expect(request).toHaveBeenCalledTimes(2);
  expect(request.mock.calls[0][1].signal.aborted).toBe(false);
  finish[0]({ data_url: 'first' });
  await Promise.resolve(); await Promise.resolve();
  expect(request).toHaveBeenCalledTimes(3);
  finish[1]({ data_url: 'second' }); finish[2]({ data_url: 'visible' });
  expect(await visible).toBe('visible');
});

it('keeps pending deduplication outside the 16-item LRU and preserves other consumers on abort', async () => {
  const finish: ((value: { data_url: string }) => void)[] = [];
  request.mockImplementation(() => new Promise((resolve) => finish.push(resolve)));
  const { imageUrl } = await import('./files');
  const controller = new AbortController();
  const first = imageUrl('same', 's', { signal: controller.signal });
  const loads = Array.from({ length: 24 }, (_, i) => imageUrl(`queued-${i}`, 's'));
  const retained = imageUrl('same', 's');
  const duplicate = imageUrl('queued-0', 's');
  controller.abort();
  expect(await first).toBeNull();
  expect(request.mock.calls[0][1].signal.aborted).toBe(false);
  for (let i = 0; i < 25; i++) {
    finish[i]({ data_url: `url-${i}` });
    await Promise.resolve(); await Promise.resolve();
  }
  await Promise.all([retained, duplicate, ...loads]);
  expect(request).toHaveBeenCalledTimes(25);
  expect(request.mock.calls.filter(([command]) => command.path === 'queued-0')).toHaveLength(1);
});
