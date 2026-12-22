import type { ReactElement, ReactNode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { Space } from '@protocol/Space';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import type { SpaceRuntimeUpdateCode } from '@protocol/SpaceRuntimeUpdateCode';
import { t } from '../i18n';

const f = vi.hoisted(() => ({
  statuses: {} as Record<string, SpaceRuntimeUpdate>, pending: {} as Record<string, boolean>, errors: {} as Record<string, boolean>,
  load: vi.fn(), check: vi.fn(), effects: [] as (() => void)[], deps: undefined as unknown[] | undefined,
}));
vi.mock('react', async original => ({ ...await original<typeof import('react')>(), useEffect: (effect: () => void, deps: unknown[]) => {
  if (!f.deps || deps.some((v, i) => v !== f.deps?.[i])) f.effects.push(effect); f.deps = deps;
} }));
vi.mock('../transport', () => ({ remoteClient: false, transport: { request: vi.fn() } }));
vi.mock('../state/store', () => ({ useApp: vi.fn() }));
vi.mock('../state/spaces', () => ({ useSpaces: Object.assign((select: (s: unknown) => unknown) => select({ runtimeUpdates: f.statuses, runtimeUpdatePending: f.pending, runtimeUpdateErrors: f.errors }), {
  getState: () => ({ loadRuntimeUpdate: f.load, checkRuntimeUpdate: f.check }),
}) }));
vi.mock('./SpaceRuntime', () => ({ reconnectSpace: vi.fn() }));
vi.mock('./ui', () => ({ Icon: () => null, IconButton: () => null, Menu: () => null, Modal: () => null }));
vi.mock('../lib/spaceClient', () => ({ spaceClient: null }));
import { SpaceRuntimeUpdater } from './Spaces';

const id = 'a'.repeat(32), space = { id } as Space;
type Element = ReactElement<Record<string, unknown>>;
function elements(node: ReactNode): Element[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const el = node as Element; return [el, ...elements(el.props.children as ReactNode)];
}
function text(node: ReactNode): string {
  if (Array.isArray(node)) return node.map(text).join(' ');
  if (typeof node === 'string' || typeof node === 'number') return String(node);
  if (node && typeof node === 'object' && 'props' in node) return text((node as Element).props.children as ReactNode);
  return '';
}
function render() {
  const tree = SpaceRuntimeUpdater({ space }); f.effects.splice(0).forEach(run => run()); return { tree, nodes: elements(tree), text: text(tree) };
}
const status = (state: SpaceRuntimeUpdate['state']): SpaceRuntimeUpdate => ({ epoch: '1'.repeat(32), revision: 1, state, target_version: '0.1.29', installed_version: state === 'current' || state === 'updated' ? '0.1.29' : '0.1.28' });
afterEach(() => { f.statuses = {}; f.pending = {}; f.errors = {}; f.deps = undefined; f.effects = []; f.load.mockReset(); f.check.mockReset(); });

describe('Office module update controls', () => {
  it('loads read-only status once and checks only on a manual button action', () => {
    let view = render(); render(); expect(f.load).toHaveBeenCalledTimes(1); expect(f.load).toHaveBeenCalledWith(id);
    expect(f.check).not.toHaveBeenCalled();
    (view.nodes.find(e => e.type === 'button')!.props.onClick as () => void)();
    expect(f.check).toHaveBeenCalledWith(id);
    f.statuses[id] = status('checking'); view = render(); expect(view.nodes.find(e => e.type === 'button')!.props.disabled).toBe(true);
    expect(view.nodes.some(e => e.type === 'fieldset' || e.type === 'form')).toBe(false);
  });
  it('renders staged and deferred as pending deployment with the old installed version', () => {
    for (const state of ['staged', 'deferred'] as const) {
      f.statuses[id] = status(state); const view = render();
      expect(view.text).toContain(t(`space.moduleState.${state}`));
      expect(view.text).not.toContain(t('space.moduleState.updated'));
      expect(view.text).toContain('0.1.28'); expect(view.text).toContain('0.1.29');
    }
  });
  it('offers the immediate update whenever the automatic one is put off', () => {
    const button = () => render().nodes.some(e => typeof e.type === 'function' && (e.type as { name: string }).name === 'RestartModule');
    const target = space as Space & { adapter: string }; target.adapter = 'web_platform';
    for (const code of ['legacy_running', 'busy', 'readiness'] as SpaceRuntimeUpdateCode[]) { f.statuses[id] = { ...status('deferred'), code }; expect(button()).toBe(true); }
    f.statuses[id] = status('updated'); expect(button()).toBe(false);
  });
  it('shows all finite error codes locally and does not pretend an unknown version is current', () => {
    for (const code of ['release_unavailable', 'signature', 'network', 'config_missing', 'legacy_running', 'busy', 'ambiguous', 'download', 'compatibility', 'readiness', 'identity', 'cancelled', 'other', 'cleanup_required'] as SpaceRuntimeUpdateCode[]) {
      f.statuses[id] = { ...status('error'), installed_version: undefined, code };
      const view = render(); expect(view.text).toContain(t(`space.moduleCode.${code}`)); expect(view.text).toContain(t('space.moduleUnknown'));
    }
    f.errors[id] = true; expect(render().nodes.some(e => e.props.role === 'alert')).toBe(true);
  });
  it('does not describe an absent snapshot as idle, updated or an active check', () => {
    const view = render();
    expect(view.text).toContain(t('space.moduleNoStatus'));
    expect(view.text).not.toContain(t('space.moduleState.idle'));
    expect(view.text).not.toContain(t('space.moduleState.updated'));
    f.pending[id] = true; expect(render().text).toContain(t('space.moduleLoading'));
  });
  it('shows cleanup required separately without claiming that the staged module is running', () => {
    f.statuses[id] = { ...status('staged'), code: 'cleanup_required' as SpaceRuntimeUpdateCode };
    const view = render();
    expect(view.text).toContain(t('space.moduleCode.cleanup_required'));
    expect(view.text).not.toContain('cleanup_required');
    expect(view.text).not.toContain(t('space.moduleState.updated'));
  });
  it('preserves store status across a dialog remount and offers retry without starting a check on mount', () => {
    f.statuses[id] = status('deferred'); render(); f.deps = undefined;
    const reopened = render(); expect(reopened.text).toContain(t('space.moduleState.deferred'));
    expect(f.load).toHaveBeenCalledTimes(2); expect(f.check).not.toHaveBeenCalled();
    f.pending[id] = true; expect(render().nodes.find(e => e.type === 'button')!.props.disabled).toBe(true);
  });
});
