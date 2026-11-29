import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { UpdateView } from './updates';

const mocks = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock('../transport', () => ({ isDesktop: true }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: mocks.invoke }));
vi.mock('@tauri-apps/api/event', () => ({ listen: mocks.listen }));

const downloading: UpdateView = { current: '0.1.5', portable: true, channel: 'stable', auto: true, last_check: 1, ready: null,
  status: { state: 'downloading', version: '0.1.6', received: 50, total: 100 } };
const ready: UpdateView = { ...downloading, ready: { version: '0.1.6', notes: 'Update notice fix.', pub_date: null }, status: { state: 'ready', version: '0.1.6', notes: 'Update notice fix.', pub_date: null } };

beforeEach(() => { vi.resetModules(); mocks.invoke.mockReset(); mocks.listen.mockReset(); });

describe('update notifications at startup', () => {
  it('subscribes before reading the initial snapshot', async () => {
    let subscribe!: () => void;
    mocks.listen.mockImplementation(() => new Promise<void>((resolve) => { subscribe = resolve; }));
    mocks.invoke.mockResolvedValue(downloading);
    const { useUpdates } = await import('./updates');
    await vi.waitFor(() => expect(mocks.listen).toHaveBeenCalled());
    expect(mocks.invoke).not.toHaveBeenCalled();
    subscribe();
    await vi.waitFor(() => expect(useUpdates.getState().view).toEqual(downloading));
  });

  it('keeps a ready event when an older download snapshot arrives late', async () => {
    let notify!: (event: { payload: UpdateView }) => void;
    let snapshot!: (view: UpdateView) => void;
    mocks.listen.mockImplementation((_name, callback) => { notify = callback; return Promise.resolve(() => undefined); });
    mocks.invoke.mockImplementation(() => new Promise<UpdateView>((resolve) => { snapshot = resolve; }));
    const { useUpdates } = await import('./updates');
    await vi.waitFor(() => expect(mocks.invoke).toHaveBeenCalledWith('get_update', undefined));
    notify({ payload: ready });
    snapshot(downloading);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(useUpdates.getState().view).toEqual(ready);
  });

  it('loads the current state even if the event subscription fails', async () => {
    mocks.listen.mockRejectedValue(new Error('listener unavailable'));
    mocks.invoke.mockResolvedValue(ready);
    const { useUpdates } = await import('./updates');
    await vi.waitFor(() => expect(useUpdates.getState().view).toEqual(ready));
  });
});
