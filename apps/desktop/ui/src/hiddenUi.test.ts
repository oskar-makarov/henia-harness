// The four core commands the window shows since 0.1.43: the diff of a copy, auto-continue
// of one session, the history of comparisons and kinds of subagents of the user's own.
import { beforeAll, describe, expect, it, vi } from 'vitest';
import type { Event } from './protocol/types';
// The labels come from components that read the store; the store needs a window.
vi.mock('./state/store', () => ({ useApp: Object.assign(vi.fn(), { getState: () => ({ fail: vi.fn() }) }), useActive: vi.fn() }));
import { MockTransport } from './transport/mock';
import { CopiesMock } from './transport/mockCopies';
import { parseTools, typeTargetLabel } from './components/AgentTypeEditor';
import { autoContinueLabel } from './components/SessionAutoContinue';
import { setLocale } from './i18n';

beforeAll(() => setLocale('en'));

describe('the diff of a copy', () => {
  it('shows what a copy changed, file by file and line by line', async () => {
    const t = new MockTransport();
    const { diff } = await t.request({ type: 'GetWorkspaceDiff', workspace_id: 'ws4' });
    expect(diff.files.map((f) => f.path)).toEqual(['crates/henia-core/src/compact.rs', 'crates/henia-core/src/agent.rs', 'docs/compaction.md']);
    expect(diff.insertions).toBe(8);
    expect(diff.deletions).toBe(1);
    expect(diff.patch).toContain('+const MIN_SUMMARY_TOKENS');
  });

  it('is refused while the session of the copy still works, as the core does', async () => {
    const t = new MockTransport();
    await expect(t.request({ type: 'GetWorkspaceDiff', workspace_id: 'ws3' })).rejects.toThrow('"Attempt 3" is still working. Try again when it has finished.');
    const busy = new CopiesMock(() => undefined, false, true);
    expect(() => busy.handle({ type: 'GetWorkspaceDiff', workspace_id: 'ws4' })).toThrow('"Subsession" is still working');
    busy.working.clear();
    expect(busy.handle({ type: 'GetWorkspaceDiff', workspace_id: 'ws4' })).toMatchObject({ type: 'WorkspaceDiff' });
  });

  it('names a copy that is not there', async () => {
    await expect(new MockTransport().request({ type: 'GetWorkspaceDiff', workspace_id: 'nope' })).rejects.toThrow('There is no such copy.');
  });
});

describe('auto-continue of one session', () => {
  it('follows the global setting, or is on or off for this session alone', async () => {
    const t = new MockTransport();
    const events: Event[] = [];
    t.subscribe((id, e) => id === 'demo-1' && events.push(e));
    for (const value of [true, false, null]) {
      await t.request({ type: 'SetSessionAutoContinue', session_id: 'demo-1', auto_continue: value });
      const { session } = await t.request({ type: 'GetSession', session_id: 'demo-1' });
      expect(session.info.auto_continue).toBe(value);
      expect(events.findLast((e) => e.type === 'SessionUpdated')).toMatchObject({ session: { auto_continue: value } });
    }
  });

  it('says what following the setting means now', () => {
    expect(autoContinueLabel(null, null)).toBe('As in Settings');
    expect(autoContinueLabel(null, true)).toBe('As in Settings (on)');
    expect(autoContinueLabel(null, false)).toBe('As in Settings (off)');
    expect(autoContinueLabel(true, false)).toBe('Continue by itself');
    expect(autoContinueLabel(false, true)).toBe('Do not continue');
  });
});

describe('the history of comparisons', () => {
  it('lists earlier comparisons, one with an answer kept', async () => {
    const { groups } = await new MockTransport().request({ type: 'ListCompares' });
    expect(groups.map((g) => [g.id, g.picked])).toEqual([['cmp-h1', 'demo-2'], ['cmp-h2', null]]);
  });

  it('keeps one answer of a comparison not yet decided, and only one of its own', async () => {
    const t = new MockTransport();
    await expect(t.request({ type: 'PickCompare', group_id: 'cmp-h2', session_id: 'demo-2' })).rejects.toThrow('not part of the comparison');
    await expect(t.request({ type: 'PickCompare', group_id: 'gone', session_id: 'demo-2' })).rejects.toThrow('no longer exists');
    const { group } = await t.request({ type: 'PickCompare', group_id: 'cmp-h2', session_id: 'demo-14' });
    expect(group.picked).toBe('demo-14');
    const { groups } = await t.request({ type: 'ListCompares' });
    expect(groups.find((g) => g.id === 'cmp-h2')?.picked).toBe('demo-14');
  });
});

describe('kinds of subagents of the user own', () => {
  const kind = { name: '  tester ', description: 'Writes tests', instructions: 'Run them too.', target: { kind: 'inherit' as const }, tools: ['read_file', 'shell'], read_only: false, builtin: true };

  it('saves a kind under its trimmed name, never as a built-in one', async () => {
    const t = new MockTransport();
    await t.request({ type: 'SaveAgentType', agent_type: kind });
    const { types } = await t.request({ type: 'ListAgentTypes' });
    expect(types.find((a) => a.name === 'tester')).toEqual({ ...kind, name: 'tester', builtin: false });
    await t.request({ type: 'SaveAgentType', agent_type: { ...kind, name: 'tester', description: 'Writes and runs tests' } });
    const again = await t.request({ type: 'ListAgentTypes' });
    expect(again.types.filter((a) => a.name === 'tester').map((a) => a.description)).toEqual(['Writes and runs tests']);
  });

  it('refuses a kind without a name and the name of a built-in kind', async () => {
    const t = new MockTransport();
    await expect(t.request({ type: 'SaveAgentType', agent_type: { ...kind, name: '  ' } })).rejects.toThrow('needs a name');
    await expect(t.request({ type: 'SaveAgentType', agent_type: { ...kind, name: 'explore' } })).rejects.toThrow('built-in type');
  });

  it('reads the tools field: empty is the parent tools, names once each', () => {
    expect(parseTools('')).toBeNull();
    expect(parseTools('  ,  ')).toBeNull();
    expect(parseTools('read_file, grep shell,read_file')).toEqual(['read_file', 'grep', 'shell']);
  });

  it('tells the subagent default apart from the parent engine', () => {
    expect(typeTargetLabel(null)).toBe('Subagent default');
    expect(typeTargetLabel({ kind: 'inherit' })).toBe('Same as the parent session');
    expect(typeTargetLabel({ kind: 'agent', agent_id: 'codex', model: null })).toBe('codex');
  });
});
