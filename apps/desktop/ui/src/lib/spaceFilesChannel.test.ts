import { afterEach, expect, it, vi } from 'vitest';

afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); vi.resetModules(); });

it('correlates Office file replies and rejects foreign sources, origins, spaces and channels', async () => {
  vi.resetModules();
  const listeners = new Set<(event: unknown) => void>();
  const host = { postMessage: vi.fn() };
  const space = '0123456789abcdef0123456789abcdef';
  const channel = '01234567-0123-0123-0123-012345678901';
  vi.stubGlobal('window', { parent: host });
  vi.stubGlobal('parent', host);
  vi.stubGlobal('location', { origin: 'https://henia.test', search: `?space=${space}&channel=${channel}` });
  vi.stubGlobal('addEventListener', (_: string, fn: (event: unknown) => void) => listeners.add(fn));
  vi.stubGlobal('removeEventListener', (_: string, fn: (event: unknown) => void) => listeners.delete(fn));
  const { spaceFiles } = await import('./spaceClient');
  const pending = spaceFiles('/project', 'docs/readme.md', true);
  const request = host.postMessage.mock.calls[0][0];
  const data = { ...request, result: { scope: 1, data: '# Readme' } };
  const reply = { source: host, origin: 'https://henia.test', data };
  let settled = false;
  void pending.then(() => { settled = true; });
  for (const event of [
    { ...reply, source: {} }, { ...reply, origin: 'https://evil.test' },
    { ...reply, data: { ...data, space_id: 'other' } },
    { ...reply, data: { ...data, channel: 'other' } },
    { ...reply, data: { ...data, id: 'other' } },
  ]) for (const receive of listeners) receive(event);
  await Promise.resolve();
  expect(settled).toBe(false);
  for (const receive of [...listeners]) receive(reply);
  await expect(pending).resolves.toEqual({ scope: 1, data: '# Readme' });
  expect(listeners.size).toBe(1);
  const interrupted = spaceFiles('/project', 'docs/next.md', true);
  const rejected = expect(interrupted).rejects.toThrow('connection was closed');
  for (const receive of [...listeners]) receive({ ...reply, data: { ...request, type: 'closed' } });
  await rejected;
  expect(listeners.size).toBe(1);
});
