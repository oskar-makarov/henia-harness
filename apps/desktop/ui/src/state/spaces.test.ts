import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import type { ConnectionState, Event } from '../protocol/types';

const f = vi.hoisted(() => ({ request: vi.fn(), event: null as null | ((id: string, event: Event) => void), state: null as null | ((state: ConnectionState) => void), subscriptions: 0, states: 0 }));
vi.mock('../transport', () => ({ transport: {
  request: (...args: unknown[]) => f.request(...args),
  subscribe: (listener: typeof f.event) => { f.subscriptions++; f.event = listener; return () => {}; },
  onState: (listener: typeof f.state) => { f.states++; f.state = listener; listener?.('open'); return () => {}; },
} }));
vi.mock('../lib/files', () => ({ frameUrl: () => 'fixture' }));
const id = 'a'.repeat(32), other = 'b'.repeat(32), epoch = '1'.repeat(32);
const status = (revision = 1, state: SpaceRuntimeUpdate['state'] = 'current', e = epoch): SpaceRuntimeUpdate => ({ epoch: e, revision, state, target_version: '0.1.29', installed_version: state === 'current' || state === 'updated' ? '0.1.29' : '0.1.28' });
const deferred = <T,>() => { let resolve!: (value: T) => void, reject!: (error: Error) => void; const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; }); return { promise, resolve, reject }; };
const emit = (update: SpaceRuntimeUpdate, space_id = id) => f.event?.('', { type: 'SpaceRuntimeUpdateChanged', space_id, update });
async function fixture() {
  const { useSpaces } = await import('./spaces');
  await useSpaces.getState().init(); return useSpaces;
}
beforeEach(() => {
  vi.resetModules(); f.request.mockReset(); f.event = null; f.state = null; f.subscriptions = 0; f.states = 0;
  f.request.mockImplementation(async (command: { type: string }) => command.type === 'ListSpaces' ? { spaces: [] } : { update: status() });
});

describe('Office module status ordering', () => {
  it('subscribes once, stores each profile independently, and never checks on init or Get', async () => {
    const s = await fixture(); await s.getState().init();
    await s.getState().loadRuntimeUpdate(id); emit(status(2, 'deferred'), other);
    expect(f.subscriptions).toBe(1); expect(f.states).toBe(1);
    expect(s.getState().runtimeUpdates[id].state).toBe('current');
    expect(s.getState().runtimeUpdates[other].state).toBe('deferred');
    expect(f.request.mock.calls.map(c => c[0].type)).toEqual(['ListSpaces', 'GetSpaceRuntimeUpdate']);
  });
  it('does not let a late Get replace a newer event or a new epoch with a lower revision', async () => {
    const s = await fixture(), pending = deferred<{ update: SpaceRuntimeUpdate }>();
    emit(status(90)); f.request.mockReturnValueOnce(pending.promise);
    const get = s.getState().loadRuntimeUpdate(id);
    emit(status(1, 'staged', '2'.repeat(32)));
    pending.resolve({ update: status(91, 'updated') }); await get;
    expect(s.getState().runtimeUpdates[id]).toEqual(status(1, 'staged', '2'.repeat(32)));
    emit(status(100, 'updated'));
    expect(s.getState().runtimeUpdates[id].state).toBe('staged');
  });
  it('keeps same-epoch revisions monotonic and rejects inconsistent snapshot epochs', async () => {
    const s = await fixture(); emit(status(5, 'deferred')); emit(status(4, 'updated'));
    emit(status(5, 'updated'));
    f.request.mockResolvedValueOnce({ update: status(99, 'updated', '3'.repeat(32)) });
    await s.getState().loadRuntimeUpdate(id);
    expect(s.getState().runtimeUpdates[id]).toEqual(status(5, 'deferred'));
    f.request.mockResolvedValueOnce({ update: status(3, 'updated') }); await s.getState().loadRuntimeUpdate(id);
    expect(s.getState().runtimeUpdates[id].revision).toBe(5);
  });
  it('invalidates old callbacks on reconnect and refreshes only the open dialog with Get', async () => {
    const s = await fixture(), old = deferred<{ update: SpaceRuntimeUpdate }>();
    s.setState({ dialogId: id }); f.request.mockReturnValueOnce(old.promise);
    const get = s.getState().loadRuntimeUpdate(id); emit(status(9));
    f.state?.('closed'); emit(status(100, 'updated'));
    expect(s.getState().runtimeUpdates[id]).toBeUndefined();
    f.state?.('connecting'); f.request.mockResolvedValueOnce({ update: status(1, 'checking', '4'.repeat(32)) });
    f.state?.('open'); await vi.waitFor(() => expect(s.getState().runtimeUpdates[id]?.epoch).toBe('4'.repeat(32)));
    f.state?.('open');
    old.resolve({ update: status(100, 'updated') }); await get;
    expect(s.getState().runtimeUpdates[id].state).toBe('checking');
    expect(f.request.mock.calls.filter(c => c[0].type === 'CheckSpaceRuntimeUpdate')).toHaveLength(0);
    expect(f.request.mock.calls.filter(c => c[0].type === 'GetSpaceRuntimeUpdate')).toHaveLength(2);
    expect(f.subscriptions).toBe(1);
  });
  it('keeps a manual job through dialog close/reopen and guards its late response against events', async () => {
    const s = await fixture(), pending = deferred<{ update: SpaceRuntimeUpdate }>();
    f.request.mockReturnValueOnce(pending.promise); const check = s.getState().checkRuntimeUpdate(id);
    s.setState({ dialogId: null }); emit(status(2, 'checking')); s.setState({ dialogId: id });
    await s.getState().loadRuntimeUpdate(id);
    emit(status(3, 'deferred')); pending.resolve({ update: status(1, 'checking') }); await check;
    expect(s.getState().runtimeUpdates[id].state).toBe('deferred');
    expect(f.request.mock.calls.filter(c => c[0].type === 'CheckSpaceRuntimeUpdate')).toHaveLength(1);
    expect(f.request.mock.calls.filter(c => c[0].type === 'GetSpaceRuntimeUpdate')).toHaveLength(0);
    expect(s.getState().runtimeUpdatePending[id]).toBe(false);
  });
  it('shows a request error only if no newer status event has arrived', async () => {
    const s = await fixture(), pending = deferred<{ update: SpaceRuntimeUpdate }>();
    f.request.mockReturnValueOnce(pending.promise); const get = s.getState().loadRuntimeUpdate(id);
    emit(status(2, 'current')); pending.reject(new Error('fixture failure')); await get;
    expect(s.getState().runtimeUpdateErrors[id]).not.toBe(true);
    f.request.mockRejectedValueOnce(new Error('fixture failure')); await s.getState().loadRuntimeUpdate(id);
    expect(s.getState().runtimeUpdateErrors[id]).toBe(true);
    expect(s.getState().runtimeUpdates[id].state).toBe('current');
  });
  it('does not discard one profile snapshot because another profile emitted an event', async () => {
    const s = await fixture(), pending = deferred<{ update: SpaceRuntimeUpdate }>();
    f.request.mockReturnValueOnce(pending.promise); const get = s.getState().loadRuntimeUpdate(id);
    emit(status(8, 'staged'), other); pending.resolve({ update: status(2, 'current') }); await get;
    expect(s.getState().runtimeUpdates[id].state).toBe('current');
    expect(s.getState().runtimeUpdates[other].state).toBe('staged');
  });
});
