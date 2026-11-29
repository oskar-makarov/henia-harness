import { expect, it } from 'vitest';
import type { Event, Message, SessionInfo, SessionSnapshot } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { groupFeed } from '../lib/feedGroups';
import { emptySession, fromSnapshot, reduce, type SessionState } from './reducer';

const message = (id: string, role: Message['role'], text: string): Message => ({
  id, role, text, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false,
});
const delivered = (m: Message): Event => ({ type: 'InputDelivered', queue_id: null, message: m });
const started = (id: string): Event => ({ type: 'MessageStarted', message_id: id });
const delta = (id: string, text: string): Event => ({ type: 'TextDelta', message_id: id, text });
const oldUser = message('u44', 'user', 'Are the tests green?');
const nextUser = message('u48', 'user', 'Fix the tests, then start mobile.');
const before = message('a44', 'assistant', 'Waiting for your decision.');
const after = message('a48', 'assistant', 'Starting with the tests.');
const running: SessionInfo = { ...MAIN_SESSION, id: 'order', title: 'Order', project_path: '/p', state: 'running', updated_at: 500,
  permission_mode: 'ask', provider_id: null, model: null, model_info: null, context_tokens: 0, last_error: null, created_at: 1 };
const rows = (state: SessionState) => groupFeed(state.items).flatMap((row) => row.type === 'item' && (row.item.type === 'user' || row.item.type === 'assistant') ? [[row.item.id, row.item.text]] : []);
const expected = [oldUser, before, nextUser, after].map((m) => [m.id, m.text]);
const snapshot = (): SessionSnapshot => ({
  info: running, messages: [oldUser, before, nextUser], streaming: after,
  history: [delivered(oldUser), started(before.id), delivered(nextUser), started(after.id)].map((event, i) => ({ at: 100 + i, event })),
  plan: [], queued: [], forks: [], pending_permission: null,
});

it('demonstrates why reusing an assistant ID across delivered input corrupts live and persisted order', () => {
  const events = [delivered(oldUser), started(before.id), delta(before.id, before.text), delivered(nextUser), delta(before.id, after.text)];
  const live = events.reduce((state, event, i) => reduce(state, event, 100 + i), emptySession(running));
  const broken = snapshot();
  broken.messages = [oldUser, nextUser];
  broken.streaming = { ...before, text: before.text + after.text };
  broken.history.pop();
  const wrong = [[oldUser.id, oldUser.text], [before.id, before.text + after.text], [nextUser.id, nextUser.text]];
  expect(rows(live)).toEqual(wrong);
  expect(rows(fromSnapshot(broken))).toEqual(wrong);
  expect(rows(live)).not.toEqual(expected);
});

it('preserves a delivered-input boundary in live rendering, JSON persistence and overlapping reconnect', () => {
  const events = [delivered(oldUser), started(before.id), delta(before.id, before.text), delivered(nextUser), started(after.id), delta(after.id, after.text)];
  const live = events.reduce((state, event, i) => reduce(state, event, 100 + i), emptySession(running));
  expect(rows(live)).toEqual(expected);
  const stored: SessionSnapshot = JSON.parse(JSON.stringify(snapshot()));
  expect(rows(fromSnapshot(stored))).toEqual(expected);
  const barrier: Event = { type: 'SessionUpdated', session: running };
  const reconnected = fromSnapshot(stored, [...events, barrier, delta(after.id, ' Next step.')]);
  expect(rows(reconnected)).toEqual([...expected.slice(0, -1), [after.id, after.text + ' Next step.']]);
  expect(reconnected.items.filter((item) => item.type === 'assistant' && item.streaming).map((item) => item.id)).toEqual([after.id]);
});

it('takes covered reasoning from the snapshot and appends only reasoning after the reconnect barrier', () => {
  const stored = snapshot();
  stored.streaming = { ...after, reasoning: 'Already received.' };
  const covered: Event = { type: 'ReasoningDelta', message_id: after.id, text: 'Already received.' };
  const later: Event = { type: 'ReasoningDelta', message_id: after.id, text: ' Continue.' };
  const state = fromSnapshot(stored, [covered, { type: 'SessionUpdated', session: running }, later]);
  expect(state.items.find((item) => item.id === after.id)).toMatchObject({ reasoning: 'Already received. Continue.' });
});
