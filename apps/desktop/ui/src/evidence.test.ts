// The evidence of a turn in the interface: the card on the turn, the last checks inside
// it, whether it still holds, and the copy for a pull request.
import { afterEach, describe, expect, it } from 'vitest';
import type { Event, Message, SessionInfo } from './protocol/types';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { LANGUAGES, setLocale } from './i18n';
import { countOf, evidenceMarkdown, gateDetails, headline, publicText } from './lib/evidence';
import { groupFeed } from './lib/feedGroups';
import { emptySession, reduce, type FeedItem, type SessionState } from './state/reducer';
import type { GateCheck } from '@protocol/GateCheck';
import { evidenceFailed, evidenceNone, evidenceOld, evidencePassed } from './transport/demoEvidence';
import { MAIN_SESSION } from './transport/scenarios';

const info: SessionInfo = {
  id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};
const usage = { prompt_tokens: 1, completion_tokens: 1, reasoning_tokens: 0 };
const message: Message = { id: 'u', role: 'user', text: 'Do it', reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false };
const asked: Event = { type: 'InputDelivered', queue_id: null, message };
const done = (evidence?: TaskEvidence): Event => ({ type: 'TurnFinished', reason: 'finished', usage, cost: null, usage_known: true, ...(evidence && { evidence }) });
const gate = (id: string, passed: boolean, gave_up = false): Event => ({
  type: 'GateRan',
  gate: { id, attempt: 1, max_attempts: 2, passed, gave_up, changed: ['a.ts'], checks: [{ kind: 'command', name: 'npm test', ok: passed, summary: '', output: null, duration_ms: 1, result: null }] },
});
const run = (events: Event[], history?: Map<string, Message>): SessionState => events.reduce((st, e, i) => reduce(st, e, 10 + i, history), emptySession(info));
const turn = (st: SessionState) => st.items.find((i): i is Extract<FeedItem, { type: 'turn' }> => i.type === 'turn')!;
const passed = evidencePassed([]);

afterEach(() => setLocale('en'));

describe('the turn', () => {
  it('takes its files from the evidence', () => {
    const t = turn(run([asked, done(evidenceNone)]));
    expect([t.files, t.added, t.removed]).toEqual([2, 97, 2]);
    expect(t.evidence?.id).toBe('ev-none');
  });

  it('has no card without evidence, as from an older core', () => {
    expect(turn(run([asked, done()]))).not.toHaveProperty('evidence');
  });

  it('does not claim that a record from history still holds until the core says so', () => {
    const history = run([asked, done(passed)], new Map());
    expect(turn(history).evidence?.changed_since).toBeNull();
    expect(headline(turn(history).evidence!).tone).toBe('unsure');
    expect(evidenceMarkdown(turn(history).evidence!)).toContain('Not compared with the files as they are now.');
    const read = (changed_since: boolean) => reduce(history, { type: 'EvidenceRead', evidence: [{ ...passed, changed_since }] }, 99);
    expect(turn(read(false)).evidence?.changed_since).toBe(false);
    expect(headline(turn(read(true)).evidence!)).toEqual({ tone: 'old', text: 'Checks passed, files changed since' });
    // An answer that changes nothing keeps the state, so nothing draws again.
    expect(reduce(history, { type: 'EvidenceRead', evidence: [evidenceOld] }, 99)).toBe(history);
  });
});

describe('the line of the last checks', () => {
  const kinds = (st: SessionState) => groupFeed(st.items).map((r) => (r.type === 'item' ? r.item.type : r.type));

  it('moves into the card, the red ones before it stay', () => {
    const st = run([asked, gate('1', false), gate('2', true), done(passed)]);
    expect(kinds(st)).toEqual(['user', 'gate', 'turn']);
    const row = groupFeed(st.items).at(-1)!;
    expect(row.type === 'item' && row.item.type === 'turn' && row.item.gate?.id).toBe('2');
    // The same object each time: the card is not drawn again with every token.
    const again = groupFeed(st.items).at(-1)!;
    expect(row.type === 'item' && again.type === 'item' && row.item === again.item).toBe(true);
  });

  it('stays without a card, and is never taken from the turn before', () => {
    expect(kinds(run([asked, gate('1', true), done()]))).toEqual(['user', 'gate', 'turn']);
    const second = run([asked, gate('1', true), done(), { ...asked, message: { ...message, id: 'u2' } }, done(passed)]);
    expect(kinds(second)).toEqual(['user', 'gate', 'turn', 'user', 'turn']);
  });
});

describe('what the last checks left to look at', () => {
  const g = (c: Partial<GateCheck>): GateCheck => ({ kind: 'command', name: 'npm test', ok: true, summary: '', output: null, duration_ms: 1, result: null, ...c });
  const of = (checks: GateCheck[], e: TaskEvidence = passed) => gateDetails(e, { id: 'g', attempt: 1, max_attempts: 1, passed: true, gave_up: false, changed: [], checks });

  it('opens from the line of the check', () => {
    const layout = g({ kind: 'ui_check', result: { kind: 'text', text: '' } });
    const visual = g({ kind: 'visual', result: { kind: 'text', text: '' } });
    expect(of([visual, layout])).toEqual({ of: [layout, visual, null, null, null], rest: [] });
    const red = g({ name: 'cargo test -p cli -p lsp -p parser', ok: false, output: 'no' });
    expect(of([red], evidenceFailed)).toEqual({ of: [null, null, red], rest: [] });
  });

  it('is never lost: two commands of one name, one that was not found', () => {
    const twice = { ...passed, checks: [{ ...passed.checks[4], name: 'npm test' }, { ...passed.checks[4], name: 'npm test', cwd: 'b', result: 'failed' as const }] };
    const red = g({ ok: false, output: 'red' });
    const missing = g({ name: 'nope', ok: false, output: 'not found' });
    expect(of([g({}), red, missing], twice)).toEqual({ of: [null, null], rest: [red, missing] });
    expect(gateDetails(passed, undefined)).toEqual({ of: [null, null, null, null, null], rest: [] });
  });
});

describe('the headline', () => {
  it('says no more than the outcome', () => {
    const tone = (e: TaskEvidence) => headline(e).tone;
    expect([passed, evidenceOld, evidenceNone, evidenceFailed].map(tone)).toEqual(['ok', 'old', 'none', 'bad']);
    expect(tone({ ...evidenceFailed, changed_since: true })).toBe('bad');
    expect(tone({ ...evidenceNone, changed_since: true })).toBe('none');
    expect(tone({ ...passed, outcome: 'partial' })).toBe('part');
  });
});

describe('the number after it', () => {
  it('counts what the headline is about', () => {
    expect([passed, evidenceFailed, evidenceOld, evidenceNone].map(countOf)).toEqual([{ n: 4, total: 4 }, { n: 1, total: 3 }, null, null]);
  });
});

describe('the Markdown', () => {
  it('has the checks with their exit codes and what was not verified', () => {
    const text = evidenceMarkdown(evidenceFailed);
    expect(text).toContain('### Evidence: Checks failed');
    expect(text).toContain('- Tests: `cargo test -p cli -p lsp -p parser` - exit code 101, 1m 4s');
    expect(text).toContain("- Build: `npm run build` (`editors/vscode`) - exit code 0, from the agent's log");
    expect(text).toContain('exit code 0, before the last change');
    expect(text).toContain('**Not verified**\n\n- `npm test`: you did not allow it');
    expect(text).toContain('- `crates/parser/tests/tabs.rs` (new) +47 -0');
    expect(text).toContain('State: a1b2c3d on parser-errors, with uncommitted changes (5e0c1f7a92bd)');
    expect(evidenceMarkdown(evidenceNone)).toContain('### Evidence: Not verified');
  });

  it('carries no folder of the computer, no credential, no address and no mention', () => {
    const text = evidenceMarkdown({
      ...evidencePassed([{ path: 'C:\\Users\\anna\\AppData\\Henia\\app\\1.png', width: 1100, height: 720, theme: 'dark', stale: false }]),
      request: 'See C:\\Users\\anna\\Client Work\\a.txt and "/home/anna/My Files/b.txt", mail anna@example.com, ask @bob about #12 <b>`x`</b>\nkey ghp_abcdefghijklmnopqrstuvwxyz0123456789',
      checks: [{ ...passed.checks[4], name: 'pytest /Users/anna/x/test_`a`.py' }],
    });
    for (const secret of ['anna', 'AppData', 'My Files', 'ghp_', '@bob', '#12', '<b>']) expect(text).not.toContain(secret);
    expect(text).toContain('``pytest .../test_`a`.py``'.replace('``pytest', '`` pytest').replace('.py``', '.py ``'));
    expect(text.split('\n').filter((l) => l.startsWith('>'))).toHaveLength(1);
  });

  it('leaves ordinary words alone', () => {
    expect(publicText('use aB3dE5gH7jK9mN1pQ3sT5vW7yZ9bC1dF3 now')).toBe('use *** now');
    for (const plain of ['fix src/a.ts and /api/users', 'npm run test:unit -- --reporter=dot', 'https://henia.tech/docs', 'C++ and a:b', 'src/components/settings/OAuth2LoginForm.tsx', 'feature/HEN-1234-Rename-The-Storage-Keys2']) expect(publicText(plain)).toBe(plain);
  });

  it('is there in every language', () => {
    for (const language of LANGUAGES) {
      setLocale(language);
      const text = evidenceMarkdown(evidenceFailed);
      expect(text).toContain('`npm test`');
      expect(text).not.toMatch(/evidence\.|undefined|\{\w+\}/);
    }
  });
});
