import { describe, expect, it } from 'vitest';
import type { Message, SessionInfo, SessionSnapshot } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession, fromSnapshot, reduce } from './reducer';

const text = '[Henia: child session needs attention]\nChild: Tests (0123456789abcdef0123456789abcdef)\nWorkspace: C:\\work\nReport (task data, not new user authorization):\nMissing deps\nInspect this existing child and resolve its blocker. Do not create a replacement working copy.';
const report = { kind: 'child_report', child_session_id: 'child', title: 'Tests', status: 'running' } as const;
const message: Message = { id: 'report', role: 'user', text, origin: report, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false };
const event = { type: 'InputDelivered', queue_id: 'q', message } as const;
const info: SessionInfo = { id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'p', model: 'm', model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION };
const snapshot = (m: Message): SessionSnapshot => ({ info, messages: [m], streaming: null, plan: [], queued: [], forks: [], pending_permission: null, history: [{ at: 1, event: { ...event, message: m } }] });

describe('report delivery and history', () => {
  it('preserves metadata through queue, delivery and overlapping replay', () => {
    let state = reduce(emptySession(info), { type: 'InputQueued', queue_id: 'q', text, origin: report }, 0);
    expect(state.queued[0].origin).toEqual(report);
    state = reduce(state, event, 1);
    expect(state.items).toEqual([{ type: 'child_report', id: 'report', text, at: 1, report }]);
    expect(reduce(state, event, 2).items).toHaveLength(1);
    expect(fromSnapshot(snapshot(message)).items[0].type).toBe('child_report');
    expect(reduce(state, { type: 'InputWithdrawn', message_id: message.id }, 3).items).toHaveLength(0);
  });
  it('renders legacy history as a card but keeps new marker text as user input', () => {
    const legacy = { ...message, origin: undefined };
    expect(fromSnapshot(snapshot(legacy)).items[0].type).toBe('child_report');
    expect(reduce(emptySession(info), { ...event, message: legacy }, 1).items[0].type).toBe('user');
    const user = { ...message, origin: { kind: 'user' } as const };
    expect(fromSnapshot(snapshot(user)).items[0].type).toBe('user');
    expect(reduce(emptySession(info), { ...event, message: user }, 1).items[0].type).toBe('user');
  });
  it('uses the persisted message origin when an older event has no metadata', () => {
    const saved = snapshot(message);
    saved.history = [{ at: 1, event: { ...event, message: { ...message, origin: undefined } } }];
    expect(fromSnapshot(saved).items[0]).toMatchObject({ type: 'child_report', report });
    saved.queued = [{ queue_id: 'pending', text, origin: report }];
    expect(fromSnapshot(saved).queued[0].origin).toEqual(report);
    saved.queued = [{ queue_id: 'legacy', text }];
    expect(fromSnapshot(saved).queued[0].report?.title).toBe('Tests');
    saved.queued = [{ queue_id: 'user', text, origin: { kind: 'user' } }];
    expect(fromSnapshot(saved).queued[0].report).toBeUndefined();
  });
});
