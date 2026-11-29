import { beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { Event } from '../protocol/types';

const fixture = vi.hoisted(() => ({ phone: true, listeners: [] as ((id: string, event: Event) => void)[] }));
vi.mock('react', async (original) => ({ ...await original<typeof import('react')>(), useEffect: (effect: () => void) => effect() }));
vi.mock('../transport', () => ({ get remoteClient() { return fixture.phone; }, isDesktop: false,
  transport: { request: vi.fn(), subscribe: (listener: (id: string, event: Event) => void) => { fixture.listeners.push(listener); return () => {}; }, onState: vi.fn() },
}));
let MemoryFeedLine: typeof import('../components/MemoryCard').MemoryFeedLine;
let useMemory: typeof import('./memory').useMemory;
let request: ReturnType<typeof vi.fn>;
beforeAll(async () => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  ({ MemoryFeedLine } = await import('../components/MemoryCard'));
  ({ useMemory } = await import('./memory'));
  request = vi.mocked((await import('../transport')).transport.request);
});
beforeEach(() => { useMemory.setState({ status: null, error: null }); request.mockReset(); request.mockResolvedValue({ type: 'Memory', memory: { state: 'off' } }); });
it('does not fetch memory when a phone feed mounts', () => {
  fixture.phone = true;
  renderToStaticMarkup(createElement(MemoryFeedLine));
  expect(request).not.toHaveBeenCalled();
});
it('still fetches memory for a desktop feed, including desktop Office', () => {
  fixture.phone = false;
  renderToStaticMarkup(createElement(MemoryFeedLine));
  expect(request).toHaveBeenCalledWith({ type: 'GetMemory' });
});
it('still accepts MemoryUpdated on phone without fetching', () => {
  fixture.phone = true;
  const event = { type: 'MemoryUpdated', memory: { state: 'off' } } as Event;
  for (const listener of fixture.listeners) listener('', event);
  expect(useMemory.getState().status?.state).toBe('off');
  expect(request).not.toHaveBeenCalled();
});
