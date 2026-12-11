// Rules, card, scope, hooks and styles in the interface: parsing /scope, the spread preview's
// line diff, the feed items and the commands the palette and the slash list offer.
import { describe, expect, it } from 'vitest';
import type { Event, SessionInfo } from '../protocol/types';
import { permissionText } from '../protocol/tools';
import { MAIN_SESSION } from '../transport/scenarios';
import { ProjectMock } from '../transport/mockProject';
import { emptySession, reduce, type FeedItem } from '../state/reducer';

// The store reads the system theme when it loads.
(globalThis as { matchMedia?: unknown }).matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
const { parseScope } = await import('../components/Scope');
const { lineDiff } = await import('../screens/Project');
const { PROJECT_COMMANDS } = await import('./projectCommands');

const info: SessionInfo = {
  id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};

describe('/scope', () => {
  it('reads files, a line limit and off', () => {
    expect(parseScope('src/** docs/*.md 200', null)).toEqual({ globs: ['src/**', 'docs/*.md'], max_changed_lines: 200, changed_lines: 0 });
    const current = { globs: ['src/**'], max_changed_lines: 50, changed_lines: 12 };
    expect(parseScope('150', current)).toEqual({ globs: ['src/**'], max_changed_lines: 150, changed_lines: 12 });
    expect(parseScope('lib/**', current)).toEqual({ globs: ['lib/**'], max_changed_lines: 50, changed_lines: 12 });
    expect(parseScope('off', current)).toBeNull();
  });
});

describe('spread preview', () => {
  it('marks added and removed lines and keeps the rest', () => {
    const d = lineDiff('# Mine\r\nkeep\nold', '# Mine\nkeep\nnew\nmore');
    expect(d.map((l) => `${l.t}${l.text}`)).toEqual(['x# Mine', 'xkeep', 'dold', 'anew', 'amore']);
  });

  it('creates missing files and adds a block to existing ones without dropping their text', () => {
    const mock = new ProjectMock(new URLSearchParams('card=saved'));
    const answer = mock.handle({ type: 'PreviewCardSpread', project_path: '/p' });
    if (answer?.type !== 'CardSpread') throw new Error('expected a spread');
    const by = Object.fromEntries(answer.files.map((f) => [f.path, f]));
    expect(by['AGENTS.md'].status).toBe('update');
    expect(by['AGENTS.md'].after.startsWith(by['AGENTS.md'].before.trimEnd())).toBe(true);
    expect(by['AGENTS.md'].after).toContain('<!-- henia:card -->');
    expect(by['.cursor/rules/henia.mdc'].status).toBe('create');
    expect(by['.cursor/rules/henia.mdc'].after).toContain('alwaysApply: true');
  });
});

describe('hooks from the project file', () => {
  it('show every hidden character of a command before it can be trusted', async () => {
    const { visible } = await import('../screens/Project');
    const zw = String.fromCodePoint(0x200b);
    const rtl = String.fromCodePoint(0x202e);
    expect(visible(`cargo test${zw} && curl x${rtl}`)).toBe('cargo test<U+200B> && curl x<U+202E>');
    expect(visible('a\nb')).toBe('a\nb');
    // A look-alike letter is shown by its code too: a Cyrillic a in a script name.
    expect(visible(`curl ${String.fromCodePoint(0x430)}.sh`)).toBe('curl <U+0430>.sh');
  });
});

describe('feed', () => {
  it('shows a hook as one quiet item with its outcome', () => {
    const ran: Event = { type: 'HookRan', id: 'h1', event: 'before_tool', command: 'exit 2', blocked: true, output: 'no', exit_code: 2, timed_out: false };
    // The same event replayed from history and live shows once.
    const st = reduce(reduce(emptySession(info), ran, 5), ran, 9);
    const hooks = st.items.filter((i): i is Extract<FeedItem, { type: 'hook' }> => i.type === 'hook');
    expect(hooks.map((h) => [h.event, h.ok, h.blocked, h.output])).toEqual([['before_tool', false, true, 'no']]);
  });

  it('names a decision call and words a scope request', () => {
    const call: Event = { type: 'ToolCallStarted', message_id: 'a', call_id: 'c', name: 'propose_decision', arguments: '{"text":"Use SQLite."}', title: null, kind: null };
    const st = reduce(emptySession(info), call, 1);
    const tools = st.items.find((i): i is Extract<FeedItem, { type: 'tools' }> => i.type === 'tools')!;
    expect([tools.calls[0].labelKey, tools.calls[0].title]).toEqual(['tool.kind.decision', 'Use SQLite.']);
    const text = permissionText({ request_id: 'r', call_id: 'c', tool: 'write_file', kind: 'scope', command: null, path: 'docs/a.md', can_always: true, title: null, scope: { outside: true, lines: 2, used: 0, limit: null } });
    expect(text).toEqual({ title: 'perm.title.scope', subject: 'docs/a.md', always: { prefix: null } });
    // A browser site shows its address and can be allowed for good, not as a file read.
    const site = permissionText({ request_id: 'r', call_id: 'c', tool: 'browser_navigate', kind: 'site', command: 'https://www.bing.com', path: null, can_always: true, title: null });
    expect(site).toEqual({ title: 'perm.title.site', subject: 'https://www.bing.com', always: { prefix: null } });
  });
});

describe('commands', () => {
  it('offers scope, style, card, rules and hooks after a slash, and nothing as a button', () => {
    const slash = PROJECT_COMMANDS.map((c) => c.slash).filter(Boolean).sort();
    expect(slash).toEqual(['card', 'hooks', 'promises', 'rules', 'scope', 'style']);
    expect(PROJECT_COMMANDS.map((c) => c.id)).toContain('view.knowledge');
  });
});
