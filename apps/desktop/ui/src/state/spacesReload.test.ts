import { expect, it, vi } from 'vitest';

const io = vi.hoisted(() => ({ request: vi.fn(), state: (() => {}) as (s: string) => void }));
vi.mock('../transport', () => ({
  remoteClient: true,
  transport: { request: io.request, subscribe: () => () => {}, onState: (listener: (s: string) => void) => { io.state = listener; return () => {}; } },
}));

it('asks for the spaces again after a connection that lost the first answer', async () => {
  vi.stubGlobal('localStorage', { getItem: () => 'office', setItem: () => {}, removeItem: () => {} });
  const { useSpaces } = await import('./spaces');
  io.request.mockRejectedValueOnce(new Error('The connection was closed.'));
  await useSpaces.getState().init();
  expect(useSpaces.getState().profiles).toEqual([]);
  io.request.mockResolvedValue({ spaces: [{ id: 'office', name: 'Office', projects: [] }] });
  io.state('open');
  await vi.waitFor(() => expect(useSpaces.getState().profiles).toHaveLength(1));
  expect(useSpaces.getState().activeId).toBe('office');
  io.state('closed'); io.state('open');
  expect(io.request).toHaveBeenCalledTimes(2);
});
