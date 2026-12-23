// The queue of what waits for the user: what is in it and in which order, what may be
// answered there, and that an answer reaches the session that asked.
import { beforeEach, describe, expect, it, vi } from 'vitest';

vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => undefined });
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => undefined }));
const request = vi.hoisted(() => vi.fn());
vi.mock('./transport', () => ({ remoteClient: false, isDesktop: false, transport: { request, subscribe: () => () => undefined, onState: () => () => undefined } }));

import { answeredRequests, asks, attention, enterAllows, isResult, simplePermission, spaceItems } from './lib/attention';
import { emptySession, reduce } from './state/reducer';
import type { Event, PermissionRequest, SessionInfo } from './protocol/types';

const { useApp } = await import('./state/store');
const { pending, useAttention } = await import('./state/attention');

const session = (id: string, more: Partial<SessionInfo> = {}) => ({ id, title: id, project_path: '/p', state: 'idle', updated_at: 10, kind: 'main', parent_id: null, open_questions: 0, archived_at: null, deleted_at: null, ...more }) as unknown as SessionInfo;
const ask = (more: Partial<PermissionRequest> = {}): PermissionRequest => ({ request_id: 'r1', call_id: 'c1', tool: 'shell', kind: 'command', command: 'cargo test', path: null, can_always: true, title: null, ...more });

describe('what waits', () => {
  it('comes from every project, what blocks first and the longest waiting on top', () => {
    const items = attention([
      session('done-old', { state: 'done', unseen: { at: 5 } }),
      session('done-new', { state: 'done', unseen: { at: 9 }, project_path: '/other' }),
      session('red', { state: 'done', unseen: { at: 1, outcome: 'failed' } }),
      session('broken', { state: 'error', unseen: { at: 2 } }),
      session('later', { state: 'running', open_questions: 1 }),
      session('money', { state: 'needs_balance' }),
      session('asks-new', { state: 'waiting_for_user', updated_at: 9 }),
      session('asks-old', { state: 'waiting_for_user', updated_at: 3, open_questions: 1 }),
      session('quiet', { state: 'done' }),
      session('busy', { state: 'running', unseen: { at: 1 } }),
    ]);
    expect(items.map((i) => [i.sessionId, i.kind])).toEqual([
      ['asks-old', 'question'], ['asks-new', 'permission'], ['money', 'balance'], ['later', 'later'],
      ['broken', 'error'], ['red', 'failed'], ['done-new', 'done'], ['done-old', 'done'],
    ]);
    expect(items.filter((i) => i.blocking).map((i) => i.sessionId)).toEqual(['asks-old', 'asks-new', 'money']);
    expect(items.filter(asks)).toHaveLength(4);
    expect(items.filter(isResult)).toHaveLength(4);
  });

  it('leads from a subagent, however deep, to the session with a feed', () => {
    const items = attention([
      session('main', { state: 'running' }),
      session('sub', { kind: 'subagent', parent_id: 'main', state: 'running' }),
      session('deep', { kind: 'subagent', parent_id: 'sub', state: 'waiting_for_user', title: 'Deep one' }),
      session('ready', { kind: 'subagent', parent_id: 'main', state: 'done', unseen: { at: 1 } }),
      session('child', { kind: 'subsession', parent_id: 'main', state: 'waiting_for_user' }),
    ]);
    expect(items.map((i) => [i.sessionId, i.asker, i.from])).toEqual([['main', 'deep', 'Deep one'], ['child', 'child', null]]);
  });

  it('leaves out what was archived, with all below it', () => {
    expect(attention([session('main', { archived_at: 1 }), session('sub', { kind: 'subagent', parent_id: 'main', state: 'waiting_for_user' }), session('gone', { deleted_at: 1, state: 'waiting_for_user' })])).toEqual([]);
  });
});

describe('what may be allowed in the queue', () => {
  it('is a plain request shown in full', () => {
    expect(simplePermission(ask(), undefined)).toBe(true);
    expect(simplePermission(ask({ kind: 'edit', path: 'a.txt', command: null }), undefined)).toBe(true);
    expect(simplePermission(ask({ kind: 'tool' }), '{"a":1}')).toBe(true);
  });

  it('is nothing risky, nothing hidden and no kind unknown to it', () => {
    const removal = { targets: ['a'], files: 1, bytes: 1, unrecoverable: 0, links: [], history: false, unknown: false, truncated: false };
    for (const r of [ask({ removal }), ask({ tool: 'merge_queue' }), ask({ kind: 'edit', path: 'a', paths_incomplete: true }), ask({ kind: 'edit', path: null }), ask({ command: null })]) expect(simplePermission(r, undefined)).toBe(false);
    for (const kind of ['scope', 'secret', 'budget', 'hardware', 'promise', 'new_kind'] as PermissionRequest['kind'][]) expect(simplePermission(ask({ kind }), '{}')).toBe(false);
    // A connector's call without its arguments does not say what it does.
    expect(simplePermission(ask({ kind: 'tool' }), undefined)).toBe(false);
  });
});

describe('an answer', () => {
  beforeEach(() => {
    request.mockReset().mockResolvedValue({});
    useAttention.setState({ asking: {}, open: false });
    answeredRequests.clear();
  });
  const asked = (id: string, r: PermissionRequest) => reduce({ ...emptySession(session(id, { state: 'waiting_for_user' })), busy: true }, { type: 'PermissionRequested', request: r } as Event, 1);

  it('goes to the session that asked, not to the one on screen', async () => {
    useApp.setState({ activeId: 'open', sessions: { open: asked('open', ask({ request_id: 'other' })), far: asked('far', ask()) } });
    await useApp.getState().resolvePermission('r1', 'allow_once', undefined, 'far');
    expect(request).toHaveBeenCalledWith({ type: 'ResolvePermission', session_id: 'far', request_id: 'r1', decision: { type: 'AllowOnce' } });
    const { sessions } = useApp.getState();
    expect(pending(sessions.far).permissions).toEqual([]);
    expect(pending(sessions.open).permissions).toHaveLength(1);
    await useApp.getState().answerQuestion('q1', 'Yes', 'far');
    expect(request).toHaveBeenLastCalledWith({ type: 'AnswerQuestion', session_id: 'far', question_id: 'q1', answer: 'Yes' });
  });

  it('works with no session open', async () => {
    useApp.setState({ activeId: null, sessions: {} });
    await useApp.getState().resolvePermission('r1', 'deny', undefined, 'far');
    expect(request).toHaveBeenCalledWith({ type: 'ResolvePermission', session_id: 'far', request_id: 'r1', decision: { type: 'Deny' } });
  });

  it('shows every open request with the arguments of its call', () => {
    let s = { ...emptySession(session('a', { state: 'waiting_for_user' })), busy: true };
    s = reduce(s, { type: 'ToolCallStarted', call_id: 'c2', name: 'mail', arguments: '{"to":"x"}', title: null, kind: null } as unknown as Event, 1);
    s = reduce(s, { type: 'PermissionRequested', request: ask() } as Event, 2);
    s = reduce(s, { type: 'PermissionRequested', request: ask({ request_id: 'r2', call_id: 'c2', kind: 'tool' }) } as Event, 3);
    expect(pending(s).permissions.map((p) => [p.item.id, p.args])).toEqual([['r1', undefined], ['r2', '{"to":"x"}']]);
  });

  it('does not bring back a request that was answered while its call still runs', async () => {
    useApp.setState({ activeId: null, sessions: {} });
    // As the stored history has it: nothing there says that r1 was allowed.
    const s = reduce(asked('far', ask()), { type: 'PermissionRequested', request: ask({ request_id: 'r2', call_id: 'c2' }) } as Event, 2);
    await useApp.getState().resolvePermission('r1', 'allow_once', undefined, 'far');
    expect(pending(s).permissions.map((p) => p.item.id)).toEqual(['r2']);
    // Allowed elsewhere, such as on the phone: a session that works asks for nothing.
    expect(pending({ ...s, summary: { ...s.summary, state: 'running' } }).permissions).toEqual([]);
  });

  it('is never given by an Enter meant for the queue', () => {
    const free = { typing: false, onControl: false, queueOpen: false };
    expect(enterAllows('Enter', free)).toBe(true);
    for (const busy of ['typing', 'onControl', 'queueOpen']) expect(enterAllows('Enter', { ...free, [busy]: true })).toBe(false);
    expect(enterAllows('a', free)).toBe(false);
  });

  it('is not taken from a card that has just appeared in the queue', async () => {
    const { createElement } = await import('react');
    const { renderToStaticMarkup } = await import('react-dom/server');
    const { Permission } = await import('./components/blocks');
    const item = { type: 'permission' as const, id: 'r1', request: ask(), decision: null, owner: 'far' };
    const queue = { args: undefined, layout: 'r1', onOpen: () => undefined, onAnswered: () => undefined };
    const all = (html: string) => (html.match(/<button[^>]*>/g) ?? []).map((b) => b.includes('disabled'));
    expect(all(renderToStaticMarkup(createElement(Permission, { item, queue })))).toEqual([true, true]);
    expect(all(renderToStaticMarkup(createElement(Permission, { item })))).not.toContain(true);
  });

  it('leads to the session when the request cannot be read in full', async () => {
    useAttention.setState({ open: true });
    request.mockResolvedValue({ page: { snapshot_ref: { id: 'x' } } });
    await useAttention.getState().read(session('far'));
    expect(useAttention.getState().asking.far.partial).toBe(true);
    request.mockRejectedValue(new Error('no connection'));
    await useAttention.getState().read(session('far', { updated_at: 11 }));
    expect(useAttention.getState().asking.far).toMatchObject({ at: 11, partial: true });
  });
});

describe('the list of an Office space', () => {
  it('is taken apart: known kinds, plain ids, short texts', () => {
    const good = { sessionId: 'abc-1', kind: 'permission', title: 't'.repeat(500), project: '/p', at: 3 };
    const items = spaceItems([good, { ...good, kind: 'toString' }, { ...good, sessionId: '../x' }, null, 'x', { ...good, at: 'soon', title: 5 }]);
    expect(items).toHaveLength(2);
    expect(items[0].title).toHaveLength(200);
    expect(items[1]).toMatchObject({ at: 0, title: '' });
    expect(spaceItems('x')).toEqual([]);
    expect(spaceItems(Array(80).fill(good))).toHaveLength(50);
  });
});
