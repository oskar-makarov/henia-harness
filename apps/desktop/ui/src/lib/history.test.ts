// Branches and rollback in the mock core, and the export of branches that are not shown.
import { describe, expect, it, vi } from 'vitest';
import { MockTransport } from '../transport/mock';
import type { Event, Message } from '../protocol/types';

// The export module reaches the app store, which reads the colour scheme when it starts.
vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: () => undefined, removeEventListener: () => undefined }));
const { otherBranches } = await import('./exportCommands');

const msg = (id: string, role: Message['role'], text: string): Message => ({ id, role, text, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false });

describe('branches', () => {
  it('export lists every branch but the one shown', () => {
    const md = otherBranches([{ anchor: 'a1', active: 1, tails: [[msg('u2', 'user', 'two'), msg('a2', 'assistant', 'second')], [msg('u2b', 'user', 'two, better')]] }]);
    expect(md).toContain('two');
    expect(md).toContain('second');
    expect(md).not.toContain('two, better');
    expect(otherBranches([])).toBe('');
  });

  it('the mock keeps a seeded second answer and switches to it', async () => {
    const mock = new MockTransport();
    const seen: Event[] = [];
    mock.subscribe((_, e) => seen.push(e));
    const { session } = await mock.request({ type: 'GetSession', session_id: 'demo-4' });
    expect(session.forks).toHaveLength(1);
    const fork = session.forks[0];
    expect([fork.active, fork.count]).toEqual([1, 2]);
    expect(session.messages.some((m) => m.id === fork.first_id)).toBe(true);
    const back = await mock.request({ type: 'SwitchBranch', session_id: 'demo-4', anchor: fork.anchor, index: 0 });
    expect(back.session.forks[0].active).toBe(0);
    expect(back.session.messages.some((m) => m.text.includes('200 ms'))).toBe(true);
    expect(seen.some((e) => e.type === 'HistoryChanged')).toBe(true);
  });

  it('rolling back the conversation keeps it as a branch and returns the text', async () => {
    const mock = new MockTransport();
    const { session } = await mock.request({ type: 'GetSession', session_id: 'demo-8' });
    const user = session.messages.find((m) => m.role === 'user')!;
    const preview = await mock.request({ type: 'GetRewindPreview', session_id: 'demo-8', message_id: user.id });
    expect(preview.preview.messages).toBeGreaterThan(0);
    const done = await mock.request({ type: 'Rewind', session_id: 'demo-8', message_id: user.id, mode: 'conversation', force: false });
    expect(done.text).toBe(user.text);
    const after = await mock.request({ type: 'GetSession', session_id: 'demo-8' });
    expect(after.session.messages).toHaveLength(0);
    expect(after.session.forks[0].first_id).toBe('');
  });

  it('search finds text in loaded sessions and marks it', async () => {
    const mock = new MockTransport();
    const { hits } = await mock.request({ type: 'SearchSessions', query: { text: 'permission model', project_path: null, engine: null, from: null, to: null, limit: 10 } });
    expect(hits.length).toBeGreaterThan(0);
    expect(hits[0].snippet).toContain('\u0001');
  });
});
