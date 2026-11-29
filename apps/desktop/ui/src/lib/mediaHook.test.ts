import { beforeEach, expect, it, vi } from 'vitest';
const h = vi.hoisted(() => ({ value: undefined as unknown, effect: undefined as undefined | (() => void | (() => void)), request: vi.fn() }));
vi.mock('react', () => ({ useState: () => [h.value, (value: unknown) => { h.value = value; }], useEffect: (effect: () => void | (() => void)) => { h.effect = effect; } }));
vi.mock('../transport', () => ({ transport: { request: h.request } }));
import { useVideo } from './media';

beforeEach(() => { h.value = undefined; h.request.mockReset(); });
it('revokes the object URL owned by the player on unmount', async () => {
  const create = vi.spyOn(URL, 'createObjectURL').mockReturnValue('blob:owned');
  const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
  h.request.mockResolvedValue({ data: 'eA==', mime: 'video/mp4', total_size: 1 });
  useVideo('/clip.mp4', 'session', true);
  const cleanup = h.effect!();
  await vi.waitFor(() => expect(h.value).toMatchObject({ url: 'blob:owned' }));
  if (cleanup) cleanup();
  expect(revoke).toHaveBeenCalledExactlyOnceWith('blob:owned');
  create.mockRestore(); revoke.mockRestore();
});
it('cancels an in-flight read without creating an orphan object URL', async () => {
  const create = vi.spyOn(URL, 'createObjectURL');
  let answer!: (part: unknown) => void;
  h.request.mockReturnValue(new Promise((resolve) => { answer = resolve; }));
  useVideo('/clip.mp4', 'session', true);
  const cleanup = h.effect!();
  if (cleanup) cleanup();
  answer({ data: 'eA==', mime: 'video/mp4', total_size: 1 });
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(create).not.toHaveBeenCalled();
  expect(h.value).toBeUndefined();
  create.mockRestore();
});
