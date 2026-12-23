// The second opinion on the card: where the result goes, what it says, who is asked.
import { describe, expect, it, vi } from 'vitest';

vi.stubGlobal('localStorage', { getItem: () => null, setItem: () => undefined });
const { setLocale } = await import('./i18n');
setLocale('en');
const { emptySession, reduce } = await import('./state/reducer');
const { authorMessage, opinionText, outdated, priceText, reviewers, shownOpinion } = await import('./lib/opinion');
const { evidenceMarkdown, headline } = await import('./lib/evidence');
const { demoReviews, evidenceNone, evidencePassed } = await import('./transport/demoEvidence');
import type { EngineTarget } from '@protocol/EngineTarget';
import type { Review } from '@protocol/Review';
import type { Event, SessionInfo } from './protocol/types';

const usage = { prompt_tokens: 1, completion_tokens: 1, reasoning_tokens: 0 };
const passed = evidencePassed([]);
const review: Review = {
  verdict: 'changes', summary: 'One bug.', comments: ['a.rs:3 off by one'], findings: [{ path: 'a.rs', line: 3, text: 'off by one' }],
  session_id: 'r1', engine_label: 'Codex', cost_usd: null, evidence_id: passed.id, at: 5,
};
const start = () => emptySession({ id: 's', state: 'idle', updated_at: 0 } as SessionInfo);
const done: Event = { type: 'TurnFinished', reason: 'finished', usage, cost: null, usage_known: true, evidence: passed };
const asked: Event = { type: 'InputDelivered', queue_id: null, message: { id: 'm1', role: 'user', text: 'Do it', reasoning: '', tool_calls: [], tool_call_id: null, created_at: 1 } } as unknown as Event;
const run = (events: Event[], messages?: Map<string, never>) => events.reduce((s, e, i) => reduce(s, e, i + 1, messages), start());
const card = (s: ReturnType<typeof start>) => s.items.flatMap((it) => (it.type === 'turn' && it.evidence ? [it.evidence] : []))[0];

describe('the result of a review', () => {
  it('goes to the card of its change and leaves the outcome alone', () => {
    const s = run([asked, done, { type: 'ReviewReady', review }]);
    expect(s.items.filter((it) => it.type === 'review')).toEqual([]);
    expect(card(s).reviews).toEqual([{ ...review, changed_since: false }]);
    expect(headline(card(s))).toEqual(headline(passed));
    expect(card(s).checks).toEqual(passed.checks);
  });

  it('is a line of its own when the turn is not loaded or the core is older', () => {
    expect(run([{ type: 'ReviewReady', review }]).items.map((i) => i.type)).toEqual(['review']);
    const old = { ...review, evidence_id: undefined };
    expect(run([asked, done, { type: 'ReviewReady', review: old }]).items.at(-1)?.type).toBe('review');
  });

  it('replaces the running one and becomes out of date', () => {
    const running = { ...review, running: true };
    let s = reduce(run([asked, done]), { type: 'EvidenceRead', evidence: [{ ...passed, reviews: [running] }] }, 9);
    expect(shownOpinion(card(s))?.running).toBe(true);
    s = reduce(s, { type: 'ReviewReady', review }, 10);
    expect(card(s).reviews).toHaveLength(1);
    expect(outdated(card(s).reviews![0])).toBe(false);
    s = reduce(s, { type: 'EvidenceRead', evidence: [{ ...passed, reviews: [{ ...review, changed_since: true }] }] }, 11);
    expect(outdated(card(s).reviews![0])).toBe(true);
    expect(outdated({ ...review, changed_during: true })).toBe(true);
  });

  it('says what it waits for, and an unknown price is no free one', () => {
    const child = (state: string) => ({ state }) as SessionInfo;
    const running = { ...review, running: true };
    expect(opinionText(running, child('running')).tone).toBe('work');
    expect(opinionText(running, child('waiting_for_limit')).text).toBe('waits for its limit');
    expect(opinionText(running, child('waiting_for_user')).text).toBe('waits for your answer');
    expect(opinionText({ ...review, error: 'Stopped.' }).text).toBe('review stopped');
    expect(opinionText({ ...review, error: 'boom' }).tone).toBe('bad');
    expect(opinionText(review).text).toBe('1 thing to fix');
    expect(priceText(review)).toBe('price unknown');
    expect(shownOpinion({ ...passed, reviews: [{ ...review, error: 'boom' }] })).toBeUndefined();
  });

  it('goes back to the author with its places', () => {
    const text = authorMessage(demoReviews()['ev-none'][0]);
    expect(text).toContain('- crates/parser/src/render.rs:41 The column');
    expect(text).toContain('- No test covers');
  });

  it('is told apart from the checks in the copy', () => {
    const text = evidenceMarkdown({ ...evidenceNone, reviews: demoReviews()['ev-none'] });
    expect(text).toContain('**Second opinion (not a check)**');
    expect(text).toContain('  - `crates/parser/src/render.rs:41` The column');
    expect(evidenceMarkdown({ ...evidenceNone, reviews: [{ ...review, running: true }] })).not.toContain('Second opinion');
  });
});

describe('who reviews', () => {
  const agent = (id: string, more: Partial<EngineTarget> = {}): EngineTarget => ({ target: { kind: 'agent', agent_id: id, model: null }, label: id, limited_until: null, current: false, ...more });
  const model = (m: string, more: Partial<EngineTarget> = {}): EngineTarget => ({ target: { kind: 'henia', provider_id: 'p', model: m }, label: m, limited_until: null, current: false, ...more });

  it('takes the core’s pick and one model per provider', () => {
    const { rows } = reviewers([agent('claude', { author: true }), agent('codex', { reviewer: true }), model('a'), model('b')], passed, { provider_id: 'p', model: 'b' });
    expect(rows.map((r) => [r.label, r.first, r.author])).toEqual([['claude', false, true], ['codex', true, false], ['b', false, false]]);
  });

  it('has nobody when only the author is there', () => {
    const { known, rows } = reviewers([agent('claude', { author: true })], passed, null);
    expect(known).toBe(true);
    expect(rows.some((r) => r.first)).toBe(false);
  });

  it('does not guess with an older core', () => {
    expect(reviewers([agent('claude')], passed, null).known).toBe(false);
  });
});
