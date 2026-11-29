import { describe, expect, it, vi } from 'vitest';

const { tellSpaceHost, check, setSettings, ask } = vi.hoisted(() => ({ tellSpaceHost: vi.fn(), check: vi.fn(), setSettings: vi.fn(), ask: vi.fn() }));
vi.mock('../lib/spaceClient', () => ({ spaceClient: '0123456789abcdef0123456789abcdef', tellSpaceHost, useSpaceHistory: () => null }));
vi.mock('../state/store', () => ({ useApp: Object.assign(() => null, { getState: () => ({}) }) }));
vi.mock('./Markdown', () => ({ Markdown: () => null }));
vi.mock('./ui', () => ({ CopyButton: () => null, Icon: () => null, Modal: () => null }));
vi.mock('../lib/updates', () => ({ useUpdates: Object.assign(() => null, { getState: () => ({ check, setSettings, ask }) }) }));

describe('updates inside a workspace', () => {
  it('asks the desktop shell to check, change settings and install, without an updater of its own', async () => {
    const { updateActions } = await import('./Updates');
    updateActions.check();
    updateActions.setSettings('beta', false);
    updateActions.install();
    expect(tellSpaceHost.mock.calls).toEqual([['update-check'], ['update-settings', { channel: 'beta', auto: false }], ['update']]);
    expect(check).not.toHaveBeenCalled();
    expect(setSettings).not.toHaveBeenCalled();
    expect(ask).not.toHaveBeenCalled();
  });
});
