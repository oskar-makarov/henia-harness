import type { ReactElement } from 'react';
import { beforeEach, describe, expect, it, vi } from 'vitest';

type Element = ReactElement<Record<string, unknown>>;
type Hooks = { slots: unknown[]; cursor: number; effects: (() => void)[]; cleanup: Map<number, () => void> };
const harness = vi.hoisted(() => ({
  current: null as Hooks | null,
  media: vi.fn(), getDocument: vi.fn(),
}));
vi.mock('react', async (original) => {
  const react = await original<typeof import('react')>();
  return {
    ...react,
    useState: (initial: unknown) => {
      const owner = harness.current!;
      const index = owner.cursor++;
      if (!(index in owner.slots)) owner.slots[index] = initial;
      return [owner.slots[index], (value: unknown) => { owner.slots[index] = typeof value === 'function' ? value(owner.slots[index]) : value; }];
    },
    useRef: (initial: unknown) => {
      const owner = harness.current!;
      return owner.slots[owner.cursor++] ??= { current: initial };
    },
    useEffect: (effect: () => void | (() => void), deps: unknown[]) => {
      const owner = harness.current!;
      const index = owner.cursor++;
      const previous = owner.slots[index] as unknown[] | undefined;
      owner.slots[index] = deps;
      if (!previous || deps.some((value, i) => value !== previous[i])) owner.effects.push(() => {
        owner.cleanup.get(index)?.();
        const cleanup = effect();
        if (cleanup) owner.cleanup.set(index, cleanup);
      });
    },
  };
});
vi.mock('../state/store', () => ({ useApp: () => 'dark' }));
vi.mock('../lib/artifacts', () => ({ usePreview: { getState: () => ({ showDocument: vi.fn() }) } }));
vi.mock('../lib/media', () => ({ mediaBlob: harness.media }));
vi.mock('../i18n', () => ({ t: (key: string, vars?: { message?: string }) => vars?.message ? `${key}: ${vars.message}` : key }));
vi.mock('./PreviewPane', () => ({ Frame: () => null }));
vi.mock('./Markdown', () => ({ Markdown: () => null, DocumentLinkContext: { Provider: () => null } }));
vi.mock('./ui', () => ({ IconButton: () => null, CopyButton: () => null }));
vi.mock('pdfjs-dist', () => ({ getDocument: harness.getDocument, GlobalWorkerOptions: {} }));
vi.mock('pdfjs-dist/build/pdf.worker.min.mjs?url', () => ({ default: 'worker.mjs' }));
import { DocumentPane } from './DocumentPane';
import type { DocumentRef } from '../lib/documents';

function descendants(node: unknown): Element[] {
  if (Array.isArray(node)) return node.flatMap(descendants);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as Element;
  return [element, ...descendants(element.props.children)];
}

function mount(component: (props: Record<string, unknown>) => Element, initial: Record<string, unknown>) {
  const owner: Hooks = { slots: [], cursor: 0, effects: [], cleanup: new Map() };
  let props = initial;
  let tree: Element;
  const render = (next = props) => {
    props = next;
    owner.cursor = 0;
    harness.current = owner;
    tree = component(props);
    const canvas = descendants(tree).find((e) => e.type === 'canvas');
    if (canvas) (canvas.props.ref as { current: unknown }).current = { width: 0, height: 0 };
    owner.effects.splice(0).forEach((effect) => effect());
    harness.current = null;
    return descendants(tree);
  };
  render();
  return { render, unmount: () => owner.cleanup.forEach((cleanup) => cleanup()) };
}

const ref: DocumentRef = { path: '/project/a.txt', root: '/project', sessionId: 'session-a' };
function documentView(document = ref) {
  const element = DocumentPane({ document });
  return { key: element.key, component: element.type as (props: Record<string, unknown>) => Element, props: element.props };
}

beforeEach(() => { vi.clearAllMocks(); });

describe('document loading lifecycle', () => {
  it('keys the loaded state by session and path before reading the next document', () => {
    expect(documentView().key).not.toBe(documentView({ ...ref, path: '/project/b.pdf' }).key);
    expect(documentView().key).not.toBe(documentView({ ...ref, sessionId: 'session-b' }).key);
  });

  it('aborts the originating session read and ignores a late result after closing', async () => {
    let finish!: (blob: Blob) => void;
    harness.media.mockImplementation(() => new Promise<Blob>((resolve) => { finish = resolve; }));
    const view = documentView();
    const mounted = mount(view.component, view.props);
    const signal = harness.media.mock.calls[0][2] as AbortSignal;
    expect(harness.media).toHaveBeenCalledWith(ref.path, ref.sessionId, signal);
    mounted.unmount();
    expect(signal.aborted).toBe(true);
    finish(new Blob(['stale text']));
    await Promise.resolve();
    const nodes = mounted.render();
    expect(nodes.some((node) => node.type === 'pre')).toBe(false);
  });

  it('hides loaded text synchronously on a new reference, even before effects finish', async () => {
    harness.media.mockResolvedValueOnce(new Blob(['previous document']));
    const view = documentView();
    const mounted = mount(view.component, view.props);
    await vi.waitFor(() => expect(JSON.stringify(mounted.render())).toContain('previous document'));
    harness.media.mockImplementation(() => new Promise(() => {}));
    const nodes = mounted.render({ document: { ...ref, path: '/project/b.txt' } });
    expect(JSON.stringify(nodes)).not.toContain('previous document');
    expect(nodes.find((node) => node.props.label === 'preview.save')?.props.disabled).toBe(true);
    mounted.unmount();
  });

  it('shows the real read error without any document frame', async () => {
    harness.media.mockRejectedValue(new Error('forbidden by session root'));
    const view = documentView();
    const mounted = mount(view.component, view.props);
    await vi.waitFor(() => expect(JSON.stringify(mounted.render())).toContain('forbidden by session root'));
    expect(mounted.render().some((node) => node.type === 'iframe' || node.type === 'canvas')).toBe(false);
    mounted.unmount();
  });

  it('makes Office formats download-only and never sends their bytes to a renderer', async () => {
    harness.media.mockResolvedValue(new Blob(['PK office archive']));
    const view = documentView({ ...ref, path: '/project/a.docx' });
    const mounted = mount(view.component, view.props);
    await vi.waitFor(() => expect(JSON.stringify(mounted.render())).toContain('documents.unsupported'));
    const save = mounted.render().find((node) => node.props.label === 'preview.save');
    expect(save?.props.disabled).toBe(false);
    expect(mounted.render().some((node) => node.type === 'pre' || node.type === 'iframe' || node.type === 'canvas')).toBe(false);
    mounted.unmount();
  });
});

describe('PDF lifecycle', () => {
  async function prepare() {
    harness.media.mockResolvedValue(new Blob(['pdf']));
    const view = documentView({ ...ref, path: '/project/a.pdf' });
    const parent = mount(view.component, view.props);
    let pdf: Element | undefined;
    await vi.waitFor(() => {
      pdf = parent.render().find((node) => typeof node.type === 'function' && node.type.name === 'PdfPage');
      expect(pdf).toBeDefined();
    });
    return { parent, pdf: pdf! };
  }

  it('resets page and hides the previous canvas immediately when the Blob changes', async () => {
    const getPage = vi.fn(async () => ({ getViewport: () => ({ width: 100, height: 100 }), render: () => ({ promise: Promise.resolve(), cancel: vi.fn() }) }));
    harness.getDocument.mockImplementation(() => ({ promise: Promise.resolve({ numPages: 3, getPage }), destroy: vi.fn(async () => {}) }));
    const { parent, pdf } = await prepare();
    const mounted = mount(pdf.type as (props: Record<string, unknown>) => Element, pdf.props);
    await vi.waitFor(() => expect(mounted.render().find((e) => e.type === 'canvas')?.props.hidden).toBe(false));
    const next = mounted.render().find((e) => e.props.label === 'preview.newer')!;
    (next.props.onClick as () => void)();
    await vi.waitFor(() => {
      mounted.render();
      expect(getPage).toHaveBeenLastCalledWith(2);
    });
    const nodes = mounted.render({ blob: new Blob(['different PDF']) });
    expect(nodes.find((e) => e.type === 'canvas')?.props.hidden).toBe(true);
    await vi.waitFor(() => { mounted.render(); expect(getPage).toHaveBeenLastCalledWith(1); });
    mounted.unmount(); parent.unmount();
  });

  it('cancels drawing and destroys each task once after unmount, including late completion', async () => {
    const cancel = vi.fn();
    const destroy = vi.fn(async () => {});
    let complete!: () => void;
    const drawing = new Promise<void>((resolve) => { complete = resolve; });
    harness.getDocument.mockReturnValue({ promise: Promise.resolve({ numPages: 1, getPage: async () => ({ getViewport: () => ({ width: 100, height: 100 }), render: () => ({ promise: drawing, cancel }) }) }), destroy });
    const { parent, pdf } = await prepare();
    const mounted = mount(pdf.type as (props: Record<string, unknown>) => Element, pdf.props);
    await vi.waitFor(() => expect(harness.getDocument).toHaveBeenCalledOnce());
    mounted.unmount();
    expect(cancel).toHaveBeenCalledOnce();
    expect(destroy).toHaveBeenCalledOnce();
    complete();
    await drawing;
    await Promise.resolve();
    expect(destroy).toHaveBeenCalledOnce();
    parent.unmount();
  });
});
