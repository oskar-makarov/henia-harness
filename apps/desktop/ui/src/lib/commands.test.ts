import { describe, expect, it } from 'vitest';
import { allCommands, fuzzy, parseSlash, rank, register, registerSource, slashCommands, type AppCommand } from './commands';

const cmd = (id: string, title: string, extra: Partial<AppCommand> = {}): AppCommand => ({ id, title: () => title, group: 'actions', ...extra });

describe('fuzzy', () => {
  it('finds letters in order and refuses letters out of order', () => {
    expect(fuzzy('nse', 'New session')).not.toBeNull();
    expect(fuzzy('sw', 'New session')).toBeNull();
  });
  it('ranks a word start and a substring above scattered letters', () => {
    const start = fuzzy('ses', 'New session')!.score;
    const scattered = fuzzy('ses', 'Close tabs')!.score;
    expect(start).toBeGreaterThan(scattered);
  });
  it('reports the matched positions', () => {
    expect(fuzzy('th', 'Switch theme')!.hits).toEqual([7, 8]);
  });
});

describe('the registry', () => {
  it('publishes skills before an unrelated slow command source finishes', async () => {
    let finish!: (value: AppCommand[]) => void;
    const slow = registerSource('test.slow', () => new Promise((resolve) => { finish = resolve; }));
    const skills = registerSource('test.skills', () => [cmd('skill:pdf', 'PDF', { slash: 'pdf' })]);
    const updates: string[][] = [];
    const pending = slashCommands((list) => updates.push(list.map((c) => c.id)));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(updates.some((list) => list.includes('skill:pdf'))).toBe(true);
    finish([]);
    await pending;
    slow();
    skills();
  });
  it('lists registered commands until they are taken away, and hides those whose when is false', async () => {
    const off = register(cmd('test.a', 'Alpha'));
    const hidden = register(cmd('test.b', 'Beta', { when: () => false }));
    let ids = (await allCommands()).map((c) => c.id);
    expect(ids).toContain('test.a');
    expect(ids).not.toContain('test.b');
    off();
    hidden();
    ids = (await allCommands()).map((c) => c.id);
    expect(ids).not.toContain('test.a');
  });

  it('adds what sources return and survives a source that fails', async () => {
    const a = registerSource('test.ok', () => [cmd('s:1', 'Session one', { group: 'sessions' })]);
    const b = registerSource('test.bad', () => Promise.reject(new Error('core down')));
    expect((await allCommands()).map((c) => c.id)).toContain('s:1');
    a();
    b();
  });

  it('offers only commands with a slash word to the composer', async () => {
    const a = register(cmd('test.slash', 'Rewind', { slash: 'rewind' }));
    const b = register(cmd('test.plain', 'Plain'));
    const words = (await slashCommands()).map((c) => c.slash);
    expect(words).toContain('rewind');
    expect((await slashCommands()).map((c) => c.id)).not.toContain('test.plain');
    a();
    b();
  });
});

describe('rank', () => {
  it('puts the best title first and matches the slash word', () => {
    const list = [cmd('a', 'Open settings'), cmd('b', 'New session', { slash: 'new' }), cmd('c', 'Export session', { slash: 'export' })];
    expect(rank('new', list)[0].command.id).toBe('b');
    expect(rank('/exp', list)[0].command.id).toBe('c');
    expect(rank('zzz', list)).toEqual([]);
  });
});

describe('parseSlash', () => {
  it('splits the word from its argument', () => {
    expect(parseSlash('/model gpt-5 mini')).toEqual({ name: 'model', arg: 'gpt-5 mini' });
    expect(parseSlash('/new')).toEqual({ name: 'new', arg: '' });
    expect(parseSlash('/')).toEqual({ name: '', arg: '' });
    expect(parseSlash('not a command')).toBeNull();
    expect(parseSlash('a /model')).toBeNull();
  });
});

describe('/compact', () => {
  it('is no longer hidden once the protocol has CompactSession', async () => {
    // The store reads the system theme when it loads.
    (globalThis as { matchMedia?: unknown }).matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
    const { canCompact } = await import('./builtins');
    expect(canCompact()).toBe(true);
  });
});
