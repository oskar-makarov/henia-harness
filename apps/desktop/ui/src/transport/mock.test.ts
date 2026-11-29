import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { Event, PermissionDecision } from '../protocol/types';
import { fromPage, fromSnapshot, reduce, type FeedItem, type SessionState } from '../state/reducer';
import { MockTransport } from './mock';

const MAIN = 'demo-1';
const QUIET = 'demo-5';

it('opens demo history through the page API without losing tools or permissions', async () => {
  const t = new MockTransport();
  const { page } = await t.request({ type: 'GetSessionPage', session_id: MAIN, cursor: null });
  const { session } = await t.request({ type: 'GetSession', session_id: MAIN });
  const paged = fromPage(page.session, page.entries, [], page.checkpoints, page.message_order, page.deferred_messages);
  const legacy = fromSnapshot(session);
  expect(paged.items).toEqual(legacy.items);
  expect(paged.plan).toEqual(legacy.plan);
  expect(paged.queued).toEqual(legacy.queued);
  for (let i = 0; i < 60; i++) {
    const { page: current } = await t.request({ type: 'GetSessionPage', session_id: MAIN, cursor: null });
    if (current.session.pending_permission) break;
    await vi.advanceTimersByTimeAsync(1000);
  }
  const { page: waiting } = await t.request({ type: 'GetSessionPage', session_id: MAIN, cursor: null });
  const reopened = fromPage(waiting.session, waiting.entries, [], waiting.checkpoints, waiting.message_order, waiting.deferred_messages);
  expect(reopened.items.some(item => item.type === 'permission' && item.decision === null)).toBe(true);
  expect(page.cursor).toBeNull();
  expect(page.snapshot_ref).toBeNull();
  await expect(t.request({ type: 'GetSessionPage', session_id: MAIN, cursor: 'obsolete' })).rejects.toThrow('history_changed');
});

it('does not pretend that the demo is connected to an external workspace', async () => {
  const t = new MockTransport();
  expect(await t.request({ type: 'ListSpaces' })).toEqual({ type: 'Spaces', spaces: [] });
  await expect(t.request({ type: 'OpenSpace', space_id: 'office' })).rejects.toThrow('running Henia core');
});

/** Opens a session the way the store does and keeps its state in sync with events. */
async function open(t: MockTransport, id: string) {
  const box = { state: null as unknown as SessionState };
  const buffer: Event[] = [];
  let loaded = false;
  t.subscribe((sid, e) => {
    if (sid !== id) return;
    if (loaded) box.state = reduce(box.state, e, Date.now());
    else buffer.push(e);
  });
  const { page } = await t.request({ type: 'GetSessionPage', session_id: id, cursor: null });
  box.state = fromPage(page.session, page.entries, buffer, page.checkpoints, page.message_order, page.deferred_messages);
  loaded = true;
  return box;
}

const of = <T extends FeedItem['type']>(st: SessionState, type: T) => st.items.filter((i) => i.type === type) as Extract<FeedItem, { type: T }>[];
const calls = (st: SessionState) => of(st, 'tools').flatMap((g) => g.calls);
const texts = (st: SessionState) => of(st, 'user').map((u) => u.text);
const pending = (st: SessionState) => of(st, 'permission').find((p) => p.decision === null);
const push = (st: SessionState) => calls(st).find((c) => c.title.startsWith('git push') || c.title === 'git push origin HEAD');

beforeEach(() => {
  vi.useFakeTimers();
});
afterEach(() => {
  vi.useRealTimers();
});

describe('input queue', () => {
  it('starts a turn when idle and queues input sent while the agent works', async () => {
    const t = new MockTransport();
    const s = await open(t, QUIET);
    expect(await t.request({ type: 'SendMessage', session_id: QUIET, text: 'first' })).toEqual({ type: 'MessageAccepted', queue_id: null });
    await vi.advanceTimersByTimeAsync(400);
    expect(s.state.busy).toBe(true);
    expect(texts(s.state)).toContain('first');

    const queued = await t.request({ type: 'SendMessage', session_id: QUIET, text: 'second' });
    expect(queued.queue_id).toBeTruthy();
    expect(s.state.queued.map((q) => q.text)).toEqual(['second']);
    expect(texts(s.state)).not.toContain('second');
  });

  it('delivers queued input after the current step, before the turn ends', async () => {
    const t = new MockTransport();
    const s = await open(t, QUIET);
    await t.request({ type: 'SendMessage', session_id: QUIET, text: 'first' });
    await vi.advanceTimersByTimeAsync(400);
    await t.request({ type: 'SendMessage', session_id: QUIET, text: 'second' });
    // The edit in the generic answer asks first.
    for (let i = 0; i < 20 && !pending(s.state); i++) await vi.advanceTimersByTimeAsync(1000);
    await t.request({ type: 'ResolvePermission', session_id: QUIET, request_id: pending(s.state)!.id, decision: { type: 'AllowOnce' } });
    await vi.runAllTimersAsync();

    expect(s.state.queued.every((q) => q.state === 'delivered')).toBe(true);
    expect(s.state.busy).toBe(false);
    const order = s.state.items.map((i) => (i.type === 'user' ? i.text : i.type));
    const delivered = order.lastIndexOf('second');
    expect(delivered).toBeGreaterThan(order.lastIndexOf('first'));
    expect(order.slice(order.lastIndexOf('first'), delivered)).toContain('tools');
    expect(order.lastIndexOf('turn')).toBeGreaterThan(delivered);
  });

  it('drops a queued message that was cancelled', async () => {
    const t = new MockTransport();
    const s = await open(t, QUIET);
    await t.request({ type: 'SendMessage', session_id: QUIET, text: 'first' });
    await vi.advanceTimersByTimeAsync(400);
    await t.request({ type: 'SendMessage', session_id: QUIET, text: 'second' });
    await t.request({ type: 'CancelQueued', session_id: QUIET, queue_id: s.state.queued[0].queue_id });
    await t.request({ type: 'Stop', session_id: QUIET });
    await vi.runAllTimersAsync();
    expect(s.state.queued).toEqual([]);
    expect(texts(s.state)).not.toContain('second');
  });
});

describe('permissions', () => {
  async function waitingForPush(t: MockTransport) {
    const s = await open(t, MAIN);
    for (let i = 0; i < 60 && !pending(s.state); i++) await vi.advanceTimersByTimeAsync(1000);
    return s;
  }
  const answer = async (t: MockTransport, s: { state: SessionState }, decision: PermissionDecision) => {
    await t.request({ type: 'ResolvePermission', session_id: MAIN, request_id: pending(s.state)!.id, decision });
    await vi.runAllTimersAsync();
  };

  it('pauses on a permission request and waits for the user', async () => {
    const t = new MockTransport();
    const s = await waitingForPush(t);
    expect(pending(s.state)?.request.command).toBe('git push -u origin feat/session-queue');
    expect(s.state.summary.state).toBe('waiting_for_user');
    expect(s.state.busy).toBe(true);
    expect(push(s.state)?.result).toBeNull();
  });

  it('runs the command after allow once', async () => {
    const t = new MockTransport();
    const s = await waitingForPush(t);
    await answer(t, s, { type: 'AllowOnce' });
    expect(push(s.state)?.result).toMatchObject({ kind: 'command', exit_code: 0 });
    expect(push(s.state)?.is_error).toBe(false);
    expect(s.state.busy).toBe(false);
    expect(s.state.summary.state).toBe('done');
  });

  it('tells the model about an edited command', async () => {
    const t = new MockTransport();
    const s = await waitingForPush(t);
    await answer(t, s, { type: 'Modify', command: 'git push origin HEAD' });
    const result = push(s.state)?.result;
    expect(result?.kind === 'command' && result.output).toContain('git push origin HEAD');
  });

  it('does not run the command after deny', async () => {
    const t = new MockTransport();
    const s = await waitingForPush(t);
    await answer(t, s, { type: 'Deny' });
    expect(push(s.state)).toMatchObject({ is_error: true, result: { kind: 'text', text: 'The user did not allow this action.' } });
    expect(of(s.state, 'permission').at(-1)?.decision).toBe('deny');
    expect(s.state.busy).toBe(false);
  });

  it('asks nothing in full access mode', async () => {
    const t = new MockTransport();
    await t.request({ type: 'SetPermissionMode', session_id: MAIN, mode: 'full_access' });
    const s = await open(t, MAIN);
    await vi.runAllTimersAsync();
    expect(of(s.state, 'permission')).toEqual([]);
    expect(push(s.state)?.result).toMatchObject({ kind: 'command', exit_code: 0 });
  });

  it('stop closes the pending request and ends the turn', async () => {
    const t = new MockTransport();
    const s = await waitingForPush(t);
    await t.request({ type: 'Stop', session_id: MAIN });
    await vi.runAllTimersAsync();
    expect(pending(s.state)).toBeUndefined();
    expect(of(s.state, 'turn').at(-1)?.reason).toBe('stopped');
    expect(calls(s.state).every((c) => c.result !== null)).toBe(true);
    expect(s.state.busy).toBe(false);
  });

  it('a session opened later shows the same feed as one that watched it live', async () => {
    const t = new MockTransport();
    const live = await waitingForPush(t);
    await answer(t, live, { type: 'AllowOnce' });
    const { session } = await t.request({ type: 'GetSession', session_id: MAIN });
    const later = fromSnapshot(session);
    const shape = (st: SessionState) => st.items.map((i) => (i.type === 'assistant' ? `assistant:${i.text.length}` : i.type));
    expect(shape(later)).toEqual(shape(live.state));
  });
});

describe('deleting and archiving', () => {
  const listed = async (t: MockTransport) => (await t.request({ type: 'ListSessions' })).sessions.map((s) => s.id);

  it('hides a deleted session with its subsession, brings it back on undo, and purges it later', async () => {
    const t = new MockTransport();
    const { preview } = await t.request({ type: 'PreviewDeleteSession', session_id: QUIET });
    expect(preview.subsessions).toBe(1);
    const child = (await t.request({ type: 'ListSessions' })).sessions.find((s) => s.parent_id === QUIET)!.id;

    await t.request({ type: 'DeleteSession', session_id: QUIET, force: false });
    expect(await listed(t)).not.toContain(child);
    await t.request({ type: 'UndoDeleteSession', session_id: QUIET });
    expect(await listed(t)).toEqual(expect.arrayContaining([QUIET, child]));

    await t.request({ type: 'DeleteSession', session_id: QUIET, force: false });
    await vi.advanceTimersByTimeAsync(9000);
    await expect(t.request({ type: 'GetSession', session_id: child })).rejects.toThrow();
    await expect(t.request({ type: 'UndoDeleteSession', session_id: QUIET })).rejects.toThrow();
  });

  it('asks before deleting copies with work not merged', async () => {
    const t = new MockTransport();
    const { preview } = await t.request({ type: 'PreviewDeleteSession', session_id: MAIN });
    expect(preview.unmerged.length).toBeGreaterThan(0);
    await expect(t.request({ type: 'DeleteSession', session_id: MAIN, force: false })).rejects.toThrow(/not merged/);
    await t.request({ type: 'DeleteSession', session_id: MAIN, force: true });
    expect(await listed(t)).not.toContain(MAIN);
  });

  it('archives a session with its children and restores them from a child', async () => {
    const t = new MockTransport();
    const all = (await t.request({ type: 'ListSessions' })).sessions;
    const child = all.find((s) => s.parent_id === QUIET)!.id;
    await t.request({ type: 'ArchiveSession', session_id: QUIET });
    const archived = (await t.request({ type: 'ListSessions' })).sessions.filter((s) => s.archived_at).map((s) => s.id);
    expect(archived).toEqual(expect.arrayContaining([QUIET, child]));
    await t.request({ type: 'UnarchiveSession', session_id: child });
    expect((await t.request({ type: 'ListSessions' })).sessions.some((s) => s.archived_at)).toBe(false);
  });
});
