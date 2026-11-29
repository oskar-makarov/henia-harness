import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import type { ReactElement } from 'react';
type Hooks = { slots: unknown[]; cursor: number; effects: (() => void)[]; cleanup: Map<number, () => void> };
const harness = vi.hoisted(() => ({ current: null as Hooks | null, request: vi.fn() }));
vi.mock('../transport', () => ({ isDesktop: false, transport: { request: harness.request } }));
vi.mock('./demoImages', () => ({ demoImages: new Map() }));
vi.mock('../state/store', () => ({ useApp: (pick: (state: { activeId: string }) => unknown) => pick({ activeId: 's' }) }));
vi.mock('../components/Widgets', () => ({ Viewer: () => null }));
vi.mock('../components/ui', () => ({ Icon: () => null }));
vi.mock('../i18n', () => ({ t: (key: string) => key }));
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useState(initial: unknown) {
    const owner = harness.current!, i = owner.cursor++;
    if (!(i in owner.slots)) owner.slots[i] = initial;
    return [owner.slots[i], (value: unknown) => { owner.slots[i] = typeof value === 'function' ? value(owner.slots[i]) : value; }];
  },
  useRef(initial: unknown) {
    const owner = harness.current!, i = owner.cursor++;
    return owner.slots[i] ??= { current: initial };
  },
  useEffect(effect: () => void | (() => void), deps: unknown[]) {
    const owner = harness.current!, i = owner.cursor++, previous = owner.slots[i] as unknown[] | undefined;
    owner.slots[i] = deps;
    if (!previous || deps.some((v, j) => v !== previous[j])) owner.effects.push(() => {
      owner.cleanup.get(i)?.(); owner.cleanup.delete(i);
      const cleanup = effect(); if (cleanup) owner.cleanup.set(i, cleanup);
    });
  },
}));
const observers = new Map<Element, (entries: { isIntersecting: boolean }[]) => void>();
beforeEach(() => {
  vi.resetModules(); harness.request.mockReset(); observers.clear();
  vi.stubGlobal('IntersectionObserver', class {
    node?: Element;
    constructor(readonly callback: (entries: { isIntersecting: boolean }[]) => void) {}
    observe(node: Element) { this.node = node; observers.set(node, this.callback); }
    disconnect() { if (this.node) observers.delete(this.node); }
  });
});
afterEach(() => { vi.unstubAllGlobals(); vi.restoreAllMocks(); });

function mount<T>(hook: () => T) {
  const owner: Hooks = { slots: [], cursor: 0, effects: [], cleanup: new Map() };
  const render = () => {
    owner.cursor = 0; harness.current = owner;
    const value = hook();
    for (const image of descendants(value).filter((node) => node.type === 'img')) {
      const ref = image.props.ref as { current: unknown } | undefined;
      if (ref && !ref.current) ref.current = { src: '', removeAttribute(this: { src: string }) { this.src = ''; } };
    }
    owner.effects.splice(0).forEach((effect) => effect()); harness.current = null;
    return value;
  };
  return { render, owner, unmount: () => { owner.cleanup.forEach((cleanup) => cleanup()); owner.slots = []; } };
}

it('mounts 500 offscreen image consumers without any reads and releases URL state when leaving', async () => {
  harness.request.mockResolvedValue({ data_url: 'data:image/png;base64,AA==' });
  const { useNearViewport, useImage } = await import('./files');
  const pictures = Array.from({ length: 500 }, (_, i) => {
    const picture = mount(() => {
      const near = useNearViewport();
      return { ...near, url: useImage(`${i}.png`, 's', { enabled: near.visible }) };
    });
    const node = {} as Element;
    picture.render().observe(node); picture.render();
    return { ...picture, node };
  });
  expect(observers.size).toBe(500);
  expect(harness.request).not.toHaveBeenCalled();
  observers.get(pictures[499].node)!([{ isIntersecting: true }]); pictures[499].render();
  await new Promise((resolve) => setTimeout(resolve, 0));
  expect(pictures[499].render().url).toContain('data:image');
  expect(harness.request).toHaveBeenCalledTimes(1);
  observers.get(pictures[499].node)!([{ isIntersecting: false }]); pictures[499].render();
  expect(pictures[499].render().url).toBeUndefined();
  expect(pictures[499].owner.slots.some((slot) => !!slot && typeof slot === 'object' && 'url' in slot)).toBe(false);
  pictures.forEach((picture) => picture.unmount());
  expect(observers.size).toBe(0);
});

it('unmount removes a queued hook read before the foreground slot becomes free', async () => {
  const finish: ((value: { data_url: string }) => void)[] = [];
  harness.request.mockImplementation(() => new Promise((resolve) => finish.push(resolve)));
  const { useImage, imageUrl } = await import('./files');
  const a = imageUrl('a', 's'), b = imageUrl('b', 's');
  const queued = mount(() => useImage('queued', 's'));
  queued.render(); queued.unmount();
  finish[0]({ data_url: 'a' }); finish[1]({ data_url: 'b' });
  await Promise.all([a, b]);
  expect(harness.request).toHaveBeenCalledTimes(2);
});

function descendants(node: unknown): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) return node.flatMap(descendants);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as ReactElement<Record<string, unknown>>;
  return [element, ...descendants(element.props.children)];
}

it('shows a local Blob immediately without marking upload saved, then revokes on replacement and unmount', async () => {
  const create = vi.spyOn(URL, 'createObjectURL').mockReturnValueOnce('blob:local-1').mockReturnValueOnce('blob:local-2');
  const revoke = vi.spyOn(URL, 'revokeObjectURL').mockImplementation(() => {});
  const { AttachmentCard } = await import('../components/AttachmentCard');
  let path: string | null = null, localFile = new Blob(['first'], { type: 'image/png' });
  const card = mount(() => AttachmentCard({ path, name: 'clip.png', localFile, foreground: true }));
  card.render();
  const nodes = descendants(card.render());
  expect((nodes.find((node) => node.type === 'img')?.props.ref as { current: { src: string } }).current.src).toBe('blob:local-1');
  expect(nodes.find((node) => node.type === 'button')?.props.disabled).toBe(true);
  expect(nodes[0].props.className).toContain('busy');
  expect(harness.request).not.toHaveBeenCalled();
  path = '/saved/clip.png';
  const saved = descendants(card.render());
  expect(saved.find((node) => node.type === 'button')?.props.disabled).toBe(false);
  expect(create).toHaveBeenCalledTimes(1);
  localFile = new Blob(['next'], { type: 'image/png' }); card.render();
  expect(revoke).toHaveBeenCalledWith('blob:local-1');
  card.unmount();
  expect(revoke).toHaveBeenCalledWith('blob:local-2');
  expect(revoke).toHaveBeenCalledTimes(2);
  expect(harness.request).not.toHaveBeenCalled();
});
