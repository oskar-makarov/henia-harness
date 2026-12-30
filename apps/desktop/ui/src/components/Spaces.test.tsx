import { renderToStaticMarkup } from 'react-dom/server';
import { describe, expect, it, vi } from 'vitest';
import type { Space } from '@protocol/Space';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import type { SpaceRuntimeUpdateCode } from '@protocol/SpaceRuntimeUpdateCode';
import { t } from '../i18n';

vi.mock('../transport', () => ({ remoteClient: false, transport: { request: vi.fn() } }));
vi.mock('../state/store', () => ({ useApp: vi.fn() }));
vi.mock('../state/spaces', () => ({ useSpaces: Object.assign(vi.fn(), { getState: vi.fn() }) }));
vi.mock('./SpaceRuntime', () => ({ reconnectSpace: vi.fn() }));
vi.mock('./SshServer', () => ({ SSH: 'ssh', SshDialog: () => null, SshNew: () => null }));
vi.mock('./ui', () => ({ Icon: () => null, IconButton: () => null, Menu: () => null, Modal: () => null }));
vi.mock('../lib/spaceClient', () => ({ spaceClient: null }));
import { SpaceStatus, spaceStatus } from './Spaces';

const space = { id: 'a'.repeat(32), adapter: 'web_platform', connected: true, runtime_url: 'https://office.example.test' } as Space;
const status = (state: SpaceRuntimeUpdate['state'], code?: SpaceRuntimeUpdateCode, installed: string | undefined = '0.1.28'): SpaceRuntimeUpdate =>
  ({ epoch: '1'.repeat(32), revision: 1, state, target_version: '0.1.29', installed_version: installed, ...(code ? { code } : {}) });
const noop = () => {};
const draw = (of: Space, update?: SpaceRuntimeUpdate, connecting = false, error = '') =>
  renderToStaticMarkup(<SpaceStatus space={of} update={update} connecting={connecting} error={error} onContinue={noop} onConnect={noop} onRetry={noop} onOpen={noop} />);
const buttons = (html: string) => [...html.matchAll(/<button[^>]*>([^<]*)</g)].map((m) => m[1]);
const primary = (html: string) => [...html.matchAll(/<button[^>]*btn-primary[^>]*>([^<]*)</g)].map((m) => m[1]);

describe('Office connection status', () => {
  it('asks for one thing at a time: sign in, connect, open', () => {
    expect(primary(draw({ ...space, connected: false }))).toEqual([t('space.stContinue')]);
    expect(primary(draw({ ...space, runtime_url: null }))).toEqual([t('space.autoConnect')]);
    expect(primary(draw(space, status('current', undefined, '0.1.29')))).toEqual([t('space.stOpen')]);
  });
  it('asks for nothing while it connects or updates', () => {
    expect(buttons(draw(space, undefined, true))).toEqual([]);
    for (const update of [status('checking'), status('staged'), status('deferred', 'legacy_running')]) {
      expect(spaceStatus(space, update, false)).toBe('updating');
      expect(buttons(draw(space, update))).toEqual([]);
    }
  });
  it('says why the module stayed old, which version works, and offers to try again', () => {
    for (const code of ['release_unavailable', 'signature', 'network', 'config_missing', 'ambiguous', 'download', 'compatibility', 'readiness', 'identity', 'cancelled', 'other', 'cleanup_required'] as SpaceRuntimeUpdateCode[]) {
      const html = draw(space, status(code === 'readiness' ? 'deferred' : 'error', code));
      expect(html).toContain(t(`space.moduleCode.${code}`));
      expect(html).toContain('0.1.28'); expect(html).toContain('0.1.29');
      expect(primary(html)).toEqual([t('space.stRetry')]);
      expect(html).not.toContain(t('space.st.ready'));
    }
  });
  it('waits for running work and offers the immediate update beside it', () => {
    const html = draw(space, status('deferred', 'busy'));
    expect(html).toContain(t('space.stWaitingText'));
    expect(primary(html)).toEqual([t('space.moduleRestart')]);
  });
  it('does not call an unknown version up to date, and a check of a current module does not flash as an update', () => {
    expect(draw(space)).toContain(t('space.stReadyPlain'));
    expect(spaceStatus(space, status('checking', undefined, '0.1.29'), false)).toBe('ready');
    expect(draw(space, undefined, false, 'The platform did not answer.')).toContain('The platform did not answer.');
  });
});
