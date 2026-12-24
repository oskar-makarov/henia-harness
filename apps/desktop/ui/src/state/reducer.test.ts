import { describe, expect, it, vi } from 'vitest';
import type { Event, Message, SessionInfo, SessionSnapshot } from '../protocol/types';
import { parseDiff } from '../protocol/tools';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession, fromSnapshot, reduce, type FeedItem, type LocalEvent, type SessionState } from './reducer';

const info: SessionInfo = {
  id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};

const run = (events: (Event | LocalEvent)[], from: SessionState = emptySession(info), at = 100) => events.reduce((st, e, i) => reduce(st, e, at + i), from);

const msg = (id: string, role: Message['role'], text: string): Message => ({
  id, role, text, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false,
});
const user = (id: string, text: string, queue_id: string | null = null): Event => ({ type: 'InputDelivered', queue_id, message: msg(id, 'user', text) });
const started = (id: string): Event => ({ type: 'MessageStarted', message_id: id });
const call = (id: string, name = 'shell', args = '{"command":"cargo test"}'): Event => ({ type: 'ToolCallStarted', message_id: 'a', call_id: id, name, arguments: args, title: null, kind: null });
const turnEnd: Event = { type: 'TurnFinished', reason: 'finished', usage: { prompt_tokens: 10, completion_tokens: 5, reasoning_tokens: 0 }, cost: 0.01, usage_known: true };
const of = <T extends FeedItem['type']>(st: SessionState, type: T) => st.items.filter((i) => i.type === type) as Extract<FeedItem, { type: T }>[];

const DIFF = '--- a/src/a.rs\n+++ b/src/a.rs\n@@ -3,3 +3,4 @@ fn x\n keep\n-old\n+new\n+more\n tail';

describe('reduce', () => {
  it('does not serialize a long history into duplicate keys when no covered events exist', () => {
    const snapshot: SessionSnapshot = { info, messages: [], streaming: null, plan: [], queued: [], forks: [], pending_permission: null,
      history: Array.from({ length: 5000 }, (_, at) => ({ at, event: { type: 'SessionUpdated' as const, session: info } })),
    };
    const stringify = vi.spyOn(JSON, 'stringify');
    let restored: SessionState;
    let calls: number;
    try { restored = fromSnapshot(snapshot); calls = stringify.mock.calls.length; }
    finally { stringify.mockRestore(); }
    expect(restored.summary).toEqual(info);
    expect(calls).toBe(0);
  });
  it('keeps live tools and the summary on the same turn through metadata updates', () => {
    let state = run([user('u', 'test'), call('c')]);
    expect(state.summary.state).toBe('running');
    expect(state.turn_started_at).toBe(100);
    state = reduce(state, { type: 'SessionUpdated', session: { ...info, state: 'running', updated_at: 2 } }, 105);
    state = reduce(state, { type: 'ToolCallOutput', call_id: 'c', stream: 'stdout', chunk: 'still testing' }, 110);
    expect(state.busy).toBe(true);
    expect(state.summary.state).toBe('running');
    expect(state.turn_started_at).toBe(100);
    state = reduce(state, turnEnd, 200);
    expect(state.busy).toBe(false);
    expect(state.summary.state).toBe('done');
    expect(reduce(state, { type: 'ToolCallOutput', call_id: 'c', stream: 'stdout', chunk: 'late' }, 210).busy).toBe(false);
  });

  it('starts the timer from a live running summary without a text chunk', () => {
    for (const status of ['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance'] as const) {
      const state = reduce(emptySession(info), { type: 'SessionUpdated', session: { ...info, state: status } }, 100);
      expect(state.busy).toBe(true);
      expect(state.summary.state).toBe(status);
      expect(state.turn_started_at).toBe(100);
    }
  });

  it('recovers an unfinished live tool output without resetting its timer', () => {
    let state = run([user('u', 'test'), call('c')]);
    state = reduce(state, { type: 'SessionUpdated', session: { ...info, state: 'done', updated_at: 2 } }, 110);
    state = reduce(state, { type: 'ToolCallOutput', call_id: 'c', stream: 'stdout', chunk: 'still testing' }, 120);
    expect(state.busy).toBe(true);
    expect(state.summary.state).toBe('running');
    expect(state.turn_started_at).toBe(100);
    state = reduce(state, { type: 'ToolCallFinished', call_id: 'c', result: { kind: 'text', text: 'ok' }, is_error: false }, 130);
    state = reduce(state, turnEnd, 200);
    expect(state.busy).toBe(false);
    expect(of(state, 'turn')).toHaveLength(1);
    expect(of(state, 'turn')[0].tool_calls).toBe(1);
  });

  it('keeps a foreground wait busy and does not reopen a finished turn for a background wait', () => {
    const wait = { id: 'w', call_id: 'c', conditions: [], all: false, background: false, state: 'waiting' as const, started_at: 102, timeout_ms: 1000, ended_at: null, outcome: null };
    let state = run([user('u', 'wait'), call('c', 'wait_for'), { type: 'WaitUpdated', wait }]);
    expect(state.busy).toBe(true);
    expect(state.summary.state).toBe('running');
    expect(state.turn_started_at).toBe(100);
    state = reduce(state, turnEnd, 200);
    state = reduce(state, { type: 'WaitUpdated', wait: { ...wait, background: true, state: 'met', ended_at: 210 } }, 210);
    expect(state.busy).toBe(false);
    expect(state.summary.state).toBe('done');
  });

  it('does not start a turn for an idle configuration message', () => {
    const state = run([started('config'), { type: 'TextDelta', message_id: 'config', text: 'Mode changed' }]);
    expect(state.busy).toBe(false);
    expect(state.summary.state).toBe('idle');
    expect(state.turn_started_at).toBe(0);
    const notice = run([call('config-tool'), { type: 'ToolCallOutput', call_id: 'config-tool', stream: 'stdout', chunk: 'configuration' }]);
    expect(notice.busy).toBe(false);
    expect(notice.summary.state).toBe('idle');
    const snapshot: SessionSnapshot = {
      info: { ...info, state: 'running', updated_at: 400 }, messages: [], streaming: null,
      plan: [], queued: [], pending_permission: null, forks: [], history: [
        { at: 100, event: started('config') },
        { at: 101, event: { type: 'SessionUpdated', session: { ...info, state: 'idle', updated_at: 101 } } },
      ],
    };
    expect(fromSnapshot(snapshot).turn_started_at).toBe(400);
  });

  it('restores active snapshots even after a finished historical turn and overlapping replay', () => {
    for (const status of ['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance'] as const) {
      const snapshot: SessionSnapshot = {
        info: { ...info, state: status, updated_at: 400 }, messages: [], streaming: null,
        plan: [], queued: [], pending_permission: null, forks: [],
        history: [{ at: 100, event: user('old', 'x') }, { at: 200, event: turnEnd }],
      };
      const state = fromSnapshot(snapshot);
      expect(state.busy).toBe(true);
      expect(state.summary.state).toBe(status);
      expect(state.turn_started_at).toBe(400);
      expect(reduce(state, turnEnd, 200)).toBe(state);
      for (const terminal of ['idle', 'done', 'error'] as const) {
        const idle = fromSnapshot({ ...snapshot, info: { ...snapshot.info, state: terminal } });
        expect(idle.busy).toBe(false);
        expect(idle.summary.state).toBe(terminal);
      }
    }
  });

  it('reconciles buffered reconnect events at the snapshot revision without ending the next turn', () => {
    const done: Event = { type: 'SessionUpdated', session: { ...info, state: 'done', updated_at: 200 } };
    const running: Event = { type: 'SessionUpdated', session: { ...info, state: 'running', updated_at: 300 } };
    const snapshot: SessionSnapshot = {
      info: running.session, messages: [], streaming: null, plan: [], queued: [], forks: [], pending_permission: null,
      history: [
        { at: 100, event: user('old', 'x') }, { at: 200, event: turnEnd }, { at: 201, event: done },
        { at: 300, event: user('next', 'tests') }, { at: 301, event: running }, { at: 302, event: call('test') },
      ],
    };
    const state = fromSnapshot(snapshot, [turnEnd, done, user('next', 'tests'), running, call('test')]);
    expect(state.busy).toBe(true);
    expect(state.summary.state).toBe('running');
    expect(state.turn_started_at).toBe(300);
    expect(state.turn.calls).toBe(1);
    expect(of(state, 'turn')).toHaveLength(1);
    const finished = fromSnapshot(snapshot, [{ type: 'ToolCallFinished', call_id: 'test', result: { kind: 'text', text: 'ok' }, is_error: false }, turnEnd]);
    expect(finished.busy).toBe(false);
    expect(finished.summary.state).toBe('done');
    expect(of(finished, 'turn')).toHaveLength(2);
  });

  it('replays legacy restoration errors as nonfatal warnings even while idle', () => {
    const event: Event = { type: 'Error', message: 'Mock agent could not restore its earlier conversation and starts a new one.' };
    const state = emptySession(info);
    const migrated = reduce(state, event, 42);
    expect(of(migrated, 'error')).toHaveLength(0);
    expect(of(migrated, 'warning')[0].agentName).toBe('Mock agent');
    expect(migrated.busy).toBe(false);
    expect(reduce(migrated, event, 42)).toBe(migrated);
    expect(of(reduce(migrated, event, 43), 'warning')).toHaveLength(2);
    const running = run([user('u', 'go'), started('live')]);
    expect(reduce(running, event, 44).busy).toBe(true);
  });
  it('keeps a conversation reset warning without interrupting work or duplicating replay', () => {
    const event: Event = { type: 'ConversationReset', id: 'reset-1', agent_name: 'Mock agent' };
    const running = run([user('u', 'go'), started('answer'), { type: 'TextDelta', message_id: 'answer', text: 'Working' }]);
    const warned = reduce(running, event, 102);
    expect(warned.busy).toBe(true);
    expect(warned.summary).toBe(running.summary);
    expect(warned.turn).toBe(running.turn);
    expect(of(warned, 'assistant')[0].streaming).toBe(true);
    expect(of(warned, 'error')).toHaveLength(0);
    expect(of(warned, 'warning')).toEqual([{ type: 'warning', id: 'reset-1', agentName: 'Mock agent' }]);
    expect(reduce(warned, event, 103)).toBe(warned);
    expect(of(reduce(warned, { ...event, id: 'reset-2' }, 104), 'warning')).toHaveLength(2);
    const snapshot: SessionSnapshot = { info, messages: [], streaming: null, plan: [], queued: [], forks: [], pending_permission: null, history: [{ at: 1, event }] };
    const restored = fromSnapshot(snapshot);
    expect(restored.busy).toBe(false);
    expect(of(restored, 'warning')).toEqual(of(warned, 'warning'));
    expect(reduce(restored, event, 105)).toBe(restored);
  });

  it('clears a configuration notice when the core confirms the session is idle', () => {
    const notice = run([started('notice'), { type: 'TextDelta', message_id: 'notice', text: 'Mode changed' }]);
    const session = { ...info, state: 'idle' as const, updated_at: 2 };
    const idle = reduce(notice, { type: 'SessionUpdated', session }, 110);
    expect(idle.busy).toBe(false);
    expect(of(idle, 'assistant')[0]).toMatchObject({ text: 'Mode changed', streaming: false });
    expect(of(idle, 'turn')).toHaveLength(0);
    for (const state of ['done', 'error'] as const) {
      expect(reduce(notice, { type: 'SessionUpdated', session: { ...session, state } }, 110).busy).toBe(false);
    }
    expect(reduce(notice, { type: 'SessionUpdated', session: { ...session, state: 'running' } }, 110).busy).toBe(true);
    expect(reduce(notice, { type: 'SessionUpdated', session: { ...session, updated_at: 0 } }, 110)).toBe(notice);
  });
  it('restores the live permission card even when history lost or settled it', () => {
    const request = { request_id: 'p', call_id: 'c', tool: 'ui_check', kind: 'site' as const, command: 'http://localhost:5224', path: null, can_always: true, title: null };
    const snapshot: SessionSnapshot = { info: { ...info, state: 'waiting_for_user' }, messages: [], streaming: null, plan: [], queued: [], forks: [], pending_permission: request, history: [] };
    expect(of(fromSnapshot(snapshot), 'permission')).toEqual([{ type: 'permission', id: 'p', request, decision: null }]);
    snapshot.history = [
      { at: 1, event: call('c', 'ui_check') },
      { at: 2, event: { type: 'PermissionRequested', request } },
      { at: 3, event: { type: 'ToolCallFinished', call_id: 'c', result: { kind: 'text', text: 'ok' }, is_error: false } },
    ];
    expect(of(fromSnapshot(snapshot), 'permission')).toHaveLength(1);
    expect(of(fromSnapshot(snapshot), 'permission')[0].decision).toBeNull();
  });

  it('shows a cancelled tool question as stopped rather than approved', () => {
    const state = run([call('c'), { type: 'PermissionRequested', request: { request_id: 'p', call_id: 'c', tool: 'ui_check', kind: 'site', command: 'http://localhost', path: null, can_always: true, title: null } }, { type: 'ToolCallFinished', call_id: 'c', result: { kind: 'text', text: 'Stopped by the user.' }, is_error: true }]);
    expect(of(state, 'permission')[0].decision).toBe('stopped');
  });
  it('keeps workspace browser frames out of the conversation', () => {
    const state = emptySession(info);
    expect(reduce(state, { type: 'SpaceFrame', space_id: 'office', frame: 'jpeg', width: 800, height: 600 }, 1)).toBe(state);
  });
  it('shows a handoff as one line and a review once, from history and live alike', () => {
    const handoff: Event = { type: 'EngineHandoff', handoff: { reason: 'limit', from_engine: 'agent:claude-code', from_label: 'Claude Code', to_engine: 'agent:codex', to_label: 'Codex', package: '# Handoff', at: 50 } };
    const review: Event = { type: 'ReviewReady', review: { verdict: 'changes', summary: 'One bug.', comments: ['a.rs:1 off by one'], session_id: 'r1', engine_label: 'Codex', cost_usd: 0.01 } };
    const st = run([user('u', 'x'), handoff, handoff, turnEnd, review, review]);
    expect(of(st, 'handoff').map((h) => h.handoff.to_label)).toEqual(['Codex']);
    expect(of(st, 'review').map((r) => r.review.verdict)).toEqual(['changes']);
  });

  it('shows an app card once per URL, stops it, and ignores a stop with no card', () => {
    const app = (pid: number, port: number, running: boolean): Event => ({ type: 'LocalApp', pid, url: `http://localhost:${port}/`, running });
    const st = run([app(9, 5170, false), app(1, 5173, true), app(1, 5173, true), app(1, 5173, false), app(2, 5174, true), app(1, 5173, true)]);
    expect(of(st, 'app').map((a) => [a.url, a.running])).toEqual([['http://localhost:5173/', false], ['http://localhost:5174/', true]]);
  });

  it('shows a compaction once, even when history and live events overlap', () => {
    const compaction = { id: 'k1', summary: 'did things', upto_message_id: 'u', compacted_messages: 6, auto: true, model: 'm', tokens_before: 900, tokens_after: 200 };
    const event: Event = { type: 'HistoryCompacted', compaction };
    const st = run([user('u', 'x'), event, event]);
    expect(of(st, 'compacted')).toEqual([{ type: 'compacted', id: 'k1', at: 101, compaction }]);
  });

  it('corrects a call the agent explains later, and passes over events it does not know', () => {
    const late = (args: string, title: string): Event => ({ type: 'ToolCallStarted', message_id: 'a', call_id: 'c1', name: 'Terminal', arguments: args, title, kind: 'execute' });
    const st = run([user('u', 'x'), late('{}', 'Terminal'), late('{"command":"cargo test"}', 'cargo test')]);
    expect(of(st, 'tools')).toHaveLength(1);
    expect(of(st, 'tools')[0].calls.map((c) => [c.title, c.arguments])).toEqual([['cargo test', '{"command":"cargo test"}']]);
    expect(st.turn.calls).toBe(1);
    expect(reduce(st, { type: 'FromTheFuture' } as unknown as Event, 1)).toBe(st);
  });

  it('names the web tools and shows what they fetch or search', () => {
    const st = run([user('u', 'x'), call('c1', 'web_fetch', '{"url":"https://example.com"}'), call('c2', 'web_search', '{"query":"henia"}')]);
    expect(of(st, 'tools')[0].calls.map((c) => [c.view, c.labelKey, c.title])).toEqual([['web', 'tool.kind.fetchPage', 'https://example.com'], ['web', 'tool.kind.search', 'henia']]);
  });

  it('streams text into the last message and leaves other items untouched', () => {
    const before = run([user('u1', 'hi'), started('a1'), { type: 'TextDelta', message_id: 'a1', text: 'Hel' }]);
    const after = run([{ type: 'TextDelta', message_id: 'a1', text: 'lo' }], before);
    expect(of(after, 'assistant')[0].text).toBe('Hello');
    expect(after.items[0]).toBe(before.items[0]);
    expect(after.items[1]).not.toBe(before.items[1]);
  });

  it('keeps reasoning apart from text and stops streaming when a tool starts', () => {
    const st = run([user('u', 'x'), started('a1'), { type: 'ReasoningDelta', message_id: 'a1', text: 'think' }, { type: 'TextDelta', message_id: 'a1', text: 'say' }, call('c1')]);
    expect(of(st, 'assistant')[0]).toMatchObject({ reasoning: 'think', text: 'say', streaming: false, first: true });
  });

  it('glues adjacent tool calls, names them and separates them after a message', () => {
    const st = run([user('u', 'x'), call('c1', 'read_file', '{"path":"a.rs"}'), call('c2', 'grep', '{"pattern":"todo"}'), started('a1'), { type: 'TextDelta', message_id: 'a1', text: 'Found it.' }, call('c3')]);
    const groups = of(st, 'tools');
    expect(groups.map((g) => g.calls.map((c) => c.id))).toEqual([['c1', 'c2'], ['c3']]);
    expect(groups[0].calls.map((c) => [c.view, c.labelKey, c.title])).toEqual([['read', 'tool.kind.read', 'a.rs'], ['search', 'tool.kind.search', '"todo"']]);
  });

  it('keeps the calls of consecutive steps in one list when a step has no text', () => {
    const st = run([user('u', 'x'), started('a1'), { type: 'TextDelta', message_id: 'a1', text: 'Reading.' }, call('c1', 'read_file'), started('a2'), call('c2', 'edit_file')]);
    expect(st.items.map((i) => i.type)).toEqual(['user', 'assistant', 'tools']);
    expect(of(st, 'tools')[0].calls.map((c) => c.id)).toEqual(['c1', 'c2']);
  });

  it('accumulates command output and stores the typed result with its duration', () => {
    const st = run([
      user('u', 'x'),
      call('c1'),
      { type: 'ToolCallOutput', call_id: 'c1', stream: 'stdout', chunk: 'a\n' },
      { type: 'ToolCallOutput', call_id: 'c1', stream: 'stderr', chunk: 'b' },
      { type: 'ToolCallFinished', call_id: 'c1', result: { kind: 'command', output: 'a\nb', exit_code: 1, timed_out: false, truncated: false }, is_error: false },
    ]);
    expect(of(st, 'tools')[0].calls[0]).toMatchObject({ output: 'a\nb', duration_ms: 3, result: { kind: 'command', exit_code: 1 } });
  });

  it('reads unified diffs into changes and the turn summary', () => {
    const finished = (path: string, call_id = 'c1'): Event => ({ type: 'ToolCallFinished', call_id, is_error: false, result: { kind: 'diff', path, diff: DIFF.replaceAll('src/a.rs', path) } });
    const st = run([user('u', 'x'), call('c1', 'edit_file'), finished('a.rs'), call('c2', 'edit_file'), finished('b.rs', 'c2'), turnEnd]);
    expect(st.changes.map((c) => [c.path, c.added, c.removed])).toEqual([['a.rs', 2, 1], ['b.rs', 2, 1]]);
    expect(of(st, 'turn')[0]).toMatchObject({ files: 2, added: 4, removed: 2, tool_calls: 2, reason: 'finished', cost: 0.01 });
    expect(st.busy).toBe(false);
  });

  it('counts a written file as a change and a read file as none', () => {
    const file = (path: string, action: 'read' | 'created', call_id: string): Event => ({ type: 'ToolCallFinished', call_id, is_error: false, result: { kind: 'file', path, action, size: 10, mime: 'text/plain', preview: 'hi', secret: false, diff: action === 'read' ? null : '--- /dev/null\n+++ b/n.txt\n@@ -0,0 +1 @@\n+hi', text: 'hi' } });
    const st = run([user('u', 'x'), call('c1', 'read_file'), file('a.txt', 'read', 'c1'), call('c2', 'write_file'), file('n.txt', 'created', 'c2'), turnEnd]);
    expect(st.changes.map((c) => [c.path, c.added, c.removed])).toEqual([['n.txt', 1, 0]]);
    expect(of(st, 'turn')[0]).toMatchObject({ files: 1, added: 1 });
  });

  it('numbers diff lines from the hunk header and marks new files', () => {
    const d = parseDiff(DIFF);
    expect(d.lines.map((l) => [l.t, l.old ?? null, l.new ?? null])).toEqual([['h', null, null], ['x', 3, 3], ['d', 4, null], ['a', null, 4], ['a', null, 5], ['x', 5, 6]]);
    expect(d.created).toBe(false);
    expect(parseDiff('--- /dev/null\n+++ b/x\n@@ -0,0 +1 @@\n+hi').created).toBe(true);
  });

  it('keeps one task list per turn and refreshes it in place', () => {
    const plan = (status: 'pending' | 'completed'): Event => ({ type: 'PlanUpdated', plan: [{ content: 'a', status }] });
    const st = run([user('u1', 'x'), plan('pending'), call('c1'), plan('completed'), turnEnd, user('u2', 'y'), plan('pending')]);
    expect(of(st, 'tasks').map((t) => t.steps[0].status)).toEqual(['completed', 'pending']);
    expect(st.plan[0].status).toBe('pending');
  });

  it('tracks queued input until it is delivered or cancelled, and ignores late copies', () => {
    const st = run([user('u', 'x'), { type: 'InputQueued', queue_id: 'q1', text: 'one' }, { type: 'InputQueued', queue_id: 'q2', text: 'two' }]);
    expect(st.queued.map((q) => q.text)).toEqual(['one', 'two']);
    const delivered = run([user('u2', 'one', 'q1')], st);
    expect(delivered.queued.map((q) => [q.queue_id, q.state])).toEqual([['q1', 'delivered'], ['q2', 'queued']]);
    expect(run([{ type: 'InputQueued', queue_id: 'q1', text: 'one' }], delivered).queued.map((q) => q.queue_id)).toEqual(['q1', 'q2']);
    expect(run([{ type: 'QueueDropped', queue_id: 'q1' }], delivered).queued.map((q) => q.queue_id)).toEqual(['q2']);
    expect(run([{ type: 'InputCancelled', queue_id: 'q2' }], st).queued.map((q) => q.queue_id)).toEqual(['q1']);
  });

  it('takes a message that never went out off the feed when its offline wait is cancelled', () => {
    const st = run([user('u1', 'kept'), user('u2', 'never sent'), { type: 'InputWithdrawn', message_id: 'u2' }]);
    expect(of(st, 'user').map((u) => u.text)).toEqual(['kept']);
  });

  it('closes a permission request by the local answer, by the result, or by the end of the turn', () => {
    const asked = (id: string, callId: string): Event => ({ type: 'PermissionRequested', request: { request_id: id, call_id: callId, tool: 'shell', kind: 'command', command: 'git push', path: null, can_always: true, title: null } });
    const base = run([user('u', 'x'), call('c1'), asked('p1', 'c1')]);
    expect(of(run([{ type: 'PermissionAnswered', request_id: 'p1', decision: 'deny' }], base), 'permission')[0].decision).toBe('deny');
    const refused = run([{ type: 'ToolCallFinished', call_id: 'c1', result: { kind: 'text', text: 'The user did not allow this action.' }, is_error: true }], base);
    expect(of(refused, 'permission')[0].decision).toBe('deny');
    expect(of(run([turnEnd], base), 'permission')[0].decision).toBe('stopped');
  });

  it('applies overlapping history and live events once', () => {
    const events: Event[] = [user('u', 'x'), started('a1'), call('c1'), { type: 'ToolCallFinished', call_id: 'c1', result: { kind: 'text', text: 'ok' }, is_error: false }, { type: 'Error', message: 'Could not reach the provider: down' }, turnEnd];
    const once = run(events);
    const twice = run(events, once);
    expect(twice.items).toEqual(once.items);
    expect(of(once, 'error')[0].kind).toBe('network');
  });

  it('redraws a session from a snapshot with texts from the messages', () => {
    const snapshot: SessionSnapshot = {
      info: { ...info, state: 'done' },
      messages: [msg('u1', 'user', 'Read a.rs'), { ...msg('a1', 'assistant', 'It is short.'), reasoning: 'Look first.' }],
      forks: [],
      streaming: null,
      plan: [],
      queued: [],
      pending_permission: null,
      history: [
        { at: 1000, event: user('u1', 'Read a.rs') },
        { at: 1100, event: started('a1') },
        { at: 1200, event: call('c1', 'read_file', '{"path":"a.rs"}') },
        { at: 1300, event: { type: 'PermissionRequested', request: { request_id: 'p', call_id: 'zz', tool: 'shell', kind: 'command', command: 'x', path: null, can_always: false, title: null } } },
        { at: 4000, event: turnEnd },
      ],
    };
    const st = fromSnapshot(snapshot);
    expect(st.items.map((i) => i.type)).toEqual(['user', 'assistant', 'tools', 'permission', 'turn']);
    expect(of(st, 'assistant')[0]).toMatchObject({ text: 'It is short.', reasoning: 'Look first.', streaming: false });
    expect(of(st, 'turn')[0].duration_ms).toBe(3000);
    expect(of(st, 'permission')[0].decision).toBe('stopped');
  });

  it('keeps one pause block per wait, updates it on retries and closes it on resume or cancel', () => {
    const wait = { kind: 'backoff' as const, engine: 'provider:venice', until: 5000, attempt: 1, message: '429' };
    const paused = run([user('u', 'x'), started('a1'), { type: 'TurnPaused', wait }, { type: 'TurnPaused', wait: { ...wait, attempt: 2 } }]);
    expect(of(paused, 'pause')).toHaveLength(1);
    expect(of(paused, 'pause')[0]).toMatchObject({ wait: { attempt: 2 }, end: null });
    expect(paused.busy).toBe(true);
    const resumed = run([{ type: 'TurnResumed', manual: true }], paused, 400);
    expect(of(resumed, 'pause')[0].end).toEqual({ at: 400, how: 'manual' });
    const cancelled = run([turnEnd], paused, 500);
    expect(of(cancelled, 'pause')[0].end).toEqual({ at: 500, how: 'cancelled' });
  });

  it('marks the message a schedule starts', () => {
    const st = run([{ type: 'ScheduleFired', schedule_id: 's1' }, user('u1', 'check'), turnEnd, user('u2', 'by hand')]);
    expect(of(st, 'user').map((u) => u.scheduled)).toEqual([true, undefined]);
  });
});
