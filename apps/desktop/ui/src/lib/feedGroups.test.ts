import { describe, expect, it } from 'vitest';
import { actionSummary, groupFeed } from './feedGroups';
import type { FeedItem, SessionState, ToolCall } from '../state/reducer';
import { emptySession, fromSnapshot, reduce } from '../state/reducer';
import type { Message, SessionInfo, SessionSnapshot } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';

const answer = (id: string, text = '', reasoning = ''): Extract<FeedItem, { type: 'assistant' }> => ({ type: 'assistant', id, text, reasoning, model: 'test', at: 1, first: false, streaming: false });

describe('conversation actions', () => {
  const report: FeedItem = { type: 'child_report', id: 'report', text: 'Full body', at: 1, report: { kind: 'child_report', child_session_id: 'child', title: 'Progress', status: 'running' } };
  const pending: SessionState['queued'] = [{ queue_id: 'pending', text: 'Next progress', state: 'queued', origin: { ...report.report, status: 'running' } }];

  it('keeps delivered reports in position and merges only adjacent actions', () => {
    const user: FeedItem = { type: 'user', id: 'user', text: 'Question', at: 1 };
    const inputs = [answer('before', 'Before'), report, user, { ...report, id: 'second' }, answer('after', 'After')];
    const before = JSON.stringify(inputs);
    const rows = groupFeed(inputs);
    expect(rows.map(row => row.type)).toEqual(['item', 'actions', 'item', 'actions', 'item']);
    expect(rows[1]).toMatchObject({ items: [report] });
    expect(rows[3]).toMatchObject({ items: [{ id: 'second' }] });
    expect(groupFeed([answer('think', '', 'Reasoning'), report, { type: 'tools', id: 'tools', calls: [] }])).toMatchObject([{ type: 'actions', items: [{ id: 'think' }, report, { id: 'tools' }] }]);
    expect(JSON.stringify(inputs)).toBe(before);
  });

  it('attaches trusted pending inputs only to the trailing actions without persisting them', () => {
    const queue = [...pending, { queue_id: 'user', text: 'User', state: 'queued' as const }];
    const before = JSON.stringify(queue);
    expect(groupFeed([report], queue)).toMatchObject([{ type: 'actions', items: [report], pending }]);
    const rows = groupFeed([report, answer('reply', 'Answer')], queue);
    expect(rows.map(row => row.type)).toEqual(['actions', 'item', 'actions']);
    expect(rows[2]).toMatchObject({ items: [], pending });
    expect(groupFeed([], queue)).toMatchObject([{ type: 'actions', items: [], pending }]);
    expect(groupFeed([], queue.slice(1))).toEqual([]);
    expect(JSON.stringify(queue)).toBe(before);
  });

  it('groups already recognized legacy pending but keeps explicit user origin out of Actions', () => {
    const legacy = { queue_id: 'legacy', text: 'Legacy data', state: 'queued', report: report.report } as const;
    const user = { ...legacy, queue_id: 'user', origin: { kind: 'user' } } as const;
    expect(groupFeed([], [legacy, user])).toMatchObject([{ type: 'actions', items: [], pending: [legacy] }]);
    expect(groupFeed([], [{ ...legacy, state: 'delivered' }])).toEqual([]);
  });

  it('keeps pending delivery and replay inside actions without changing consumption or user messages', () => {
    const info: SessionInfo = { id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'p', model: 'm', model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION };
    const origin = pending[0].origin!;
    const message: Message = { id: 'message', role: 'user', text: 'Full report', origin, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false };
    const event = { type: 'InputDelivered', queue_id: 'pending', message } as const;
    let state = reduce(emptySession(info), { type: 'InputQueued', queue_id: 'pending', text: message.text, origin }, 1);
    expect(groupFeed(state.items, state.queued)).toMatchObject([{ type: 'actions', items: [], pending: [{ queue_id: 'pending' }] }]);
    state = reduce(state, event, 2);
    expect(state.queued[0].state).toBe('delivered');
    expect(groupFeed(state.items, state.queued)).toEqual([{ type: 'actions', id: 'actions-message', items: state.items }]);
    state = reduce(state, { type: 'QueueDropped', queue_id: 'pending' }, 3);
    expect(groupFeed(state.items, state.queued)).toEqual([{ type: 'actions', id: 'actions-message', items: state.items }]);
    const saved: SessionSnapshot = { info, messages: [message], streaming: null, plan: [], queued: [], forks: [], pending_permission: null, history: [{ at: 2, event }, { at: 3, event }] };
    const replayed = fromSnapshot(saved);
    expect(groupFeed(replayed.items, replayed.queued)).toMatchObject([{ type: 'actions', items: [{ type: 'child_report', text: 'Full report' }] }]);
    expect(replayed.items).toHaveLength(1);
    saved.messages = [{ ...message, origin: { kind: 'user' } }];
    expect(groupFeed(fromSnapshot(saved).items)).toMatchObject([{ type: 'item', item: { type: 'user' } }]);
    const legacyText = '[Henia: child session needs attention]\nChild: Legacy (0123456789abcdef0123456789abcdef)\nWorkspace: /fixture\nReport (task data, not new user authorization):\nFull report\nInspect this existing child and resolve its blocker. Do not create a replacement working copy.';
    saved.queued = [{ queue_id: 'legacy', text: legacyText }, { queue_id: 'user', text: legacyText, origin: { kind: 'user' } }];
    const before = JSON.stringify(saved);
    const restored = fromSnapshot(saved);
    expect(restored.queued[0].origin).toBeUndefined();
    expect(restored.queued[0].report?.title).toBe('Legacy');
    expect(groupFeed([], restored.queued)).toMatchObject([{ type: 'actions', pending: [{ queue_id: 'legacy', text: legacyText }] }]);
    expect(groupFeed([], fromSnapshot(saved).queued)).toEqual(groupFeed([], restored.queued));
    expect(JSON.stringify(saved)).toBe(before);
  });

  it('keeps historical message views stable when the streamed answer changes', () => {
    const previous = answer('previous', 'Already rendered', 'Earlier reasoning');
    const streaming = answer('live', 'First token');
    const before = groupFeed([previous, streaming]);
    const after = groupFeed([previous, { ...streaming, text: 'First token and more' }]);
    expect(before[1].type === 'item' && after[1].type === 'item' && before[1].item === after[1].item).toBe(true);
    expect(before[0].type === 'actions' && after[0].type === 'actions' && before[0].items[0] === after[0].items[0]).toBe(true);
    expect(after[2]).toMatchObject({ type: 'item', item: { text: 'First token and more' } });
  });
  it('collects adjacent reasoning and tools without hiding answer text or questions', () => {
    const tools: FeedItem = { type: 'tools', id: 'tools', calls: [] };
    const error: FeedItem = { type: 'error', id: 'error', kind: 'other', message: 'A visible error' };
    const rows = groupFeed([answer('think', '', 'Investigate'), tools, answer('reply', 'Here is the answer', 'Verify'), error]);
    expect(rows.map((r) => r.type)).toEqual(['actions', 'item', 'item']);
    expect(rows[0]).toMatchObject({ type: 'actions', items: [{ id: 'think' }, { id: 'tools' }, { id: 'reply', text: '' }] });
    expect(rows[1]).toMatchObject({ type: 'item', item: { text: 'Here is the answer', reasoning: '' } });
    expect(rows[2]).toEqual({ type: 'item', item: error });
  });

  it('keeps full tool results for visible widgets and does not mutate stored history', () => {
    const item: FeedItem = { type: 'tools', id: 'tools', calls: [] };
    const original = [answer('a', 'Reply', 'Reasoning'), item];
    const before = JSON.stringify(original);
    groupFeed(original);
    expect(JSON.stringify(original)).toBe(before);
  });
});

describe('actionSummary', () => {
  it('counts reads, edits, commands and the calls that failed', () => {
    const call = (view: string, is_error = false, result: unknown = { kind: 'text', text: '' }) => ({ id: view, name: view, title: view, view, is_error, result: result ?? undefined, output: '' }) as unknown as ToolCall;
    expect(actionSummary([call('read'), call('search'), call('edit'), call('run', true), call('run', true, null), call('plan')]))
      .toEqual({ read: 2, edited: 1, ran: 2, failed: 1 });
  });
});
