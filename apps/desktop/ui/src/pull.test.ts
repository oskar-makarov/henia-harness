// The pull request of a session: what its chip says first, the text of a new one, and how
// often it is looked at.
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { PullRequest } from '@protocol/PullRequest';
import type { PullRequestDraft } from '@protocol/PullRequestDraft';
import { setLocale } from './i18n';
import { cardGaps, checksText, nextLook, pullBody, pullStatus, usePulls, watchPull } from './lib/pull';
import { transport } from './transport';
import { evidenceFailed, evidencePassed } from './transport/demoEvidence';
import { MockTransport } from './transport/mock';
import { demoPull } from './transport/mockPull';

const quiet: PullRequest = { ...demoPull, state: 'open', passed: 3, skipped: 0, failed: [], remarks: [], outside: 0, review: null };
const draft: PullRequestDraft = {
  block: null, repo: 'acme/website', from: 'acme/website', public: true, base: 'main', branch: 'x', new_branch: false, head: 'a',
  changes: [], more_changes: 0, commits: ['Fix @bob'], files: [], title: 'Fix', template: null, number: null,
};

beforeEach(() => setLocale('en'));
afterEach(() => { vi.restoreAllMocks(); });

describe('the chip', () => {
  it('names what needs the user first', () => {
    const say = (over: Partial<PullRequest>) => pullStatus({ ...quiet, ...over }).text;
    const all = { conflicts: true, failed: demoPull.failed, remarks: demoPull.remarks, pending: 2 };
    expect(say(all)).toBe('Conflicts');
    expect(say({ ...all, conflicts: false })).toBe('CI failed');
    expect(say({ ...all, conflicts: false, failed: [] })).toBe('2 open remarks');
    expect(say({ pending: 1, state: 'draft' })).toBe('CI is running');
    expect(say({ state: 'draft' })).toBe('Draft');
    expect(say({})).toBe('CI passed');
    expect(say({ ...all, state: 'merged' })).toBe('Merged');
  });

  it('claims nothing about checks that were not read or not there', () => {
    expect(pullStatus({ ...quiet, unread: 4 })).toMatchObject({ tone: 'calm', text: 'Open' });
    expect(pullStatus({ ...quiet, passed: 0 }).tone).toBe('calm');
    expect(checksText({ ...quiet, passed: 0 })).toBe('No checks');
    expect(checksText({ ...demoPull, pending: 2, unread: 1 })).toBe('4 passed, 2 failed, 2 running, 1 skipped or cancelled, 1 more on GitHub');
  });
});

describe('the description', () => {
  it('has the template of the project first and the card after it', () => {
    const text = pullBody({ ...draft, template: '## Why' }, [], evidenceFailed);
    expect(text.startsWith('## Why\n\n### Evidence: Checks failed')).toBe(true);
    expect(text).toContain('Recorded by [Henia](https://henia.tech), not by the agent.');
  });

  it('lists several commits, with nothing in them read as a mention', () => {
    expect(pullBody({ ...draft, commits: ['Fix @bob', 'Two'] }, [], null)).toBe('- Fix @\u200bbob\n- Two');
    expect(pullBody(draft, [], null)).toBe('');
  });

  it('says when the pull request is wider than the card', () => {
    const card = evidencePassed([]);
    const inside = card.files.map((f) => `web/${f.path}`);
    expect(cardGaps(inside, card)).toEqual([]);
    expect(pullBody({ ...draft, files: inside }, inside, card)).not.toContain('about the last turn');
    expect(pullBody({ ...draft, files: ['README.md'] }, inside, card)).toContain('1 more file of this pull request is not covered');
    // A file the checks ran on was left out: they were not about this pull request alone.
    expect(cardGaps(inside.slice(1), card)).toEqual(['1 file the card is about is not in this pull request.']);
    expect(cardGaps(inside, { ...card, files_total: 500 })).toEqual(['The card is about the last turn and may not cover every file of this pull request.']);
  });
});

describe('looking', () => {
  const view = (pull: PullRequest | null) => ({ pull, block: null, error: null, checked_at: 1, ahead: 0, changed: 0 });
  it('goes on only while it is open, more often while CI runs', () => {
    expect(nextLook(undefined)).toBeNull();
    expect(nextLook(view(null))).toBeNull();
    expect(nextLook(view({ ...quiet, state: 'merged' }))).toBeNull();
    expect(nextLook(view({ ...quiet, pending: 1 }))).toBe(60_000);
    expect(nextLook(view(quiet))).toBe(300_000);
    expect(nextLook({ ...view(null), block: 'offline' })).toBe(300_000);
  });

  it('starts for a pull request that was just opened from here', async () => {
    vi.useFakeTimers();
    vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible' }));
    vi.spyOn(transport, 'subscribe').mockReturnValue(() => undefined);
    const asked = vi.spyOn(transport, 'request').mockResolvedValue({ type: 'PullRequest', view: view(null) } as never);
    const stop = watchPull('new');
    await vi.advanceTimersByTimeAsync(600_000);
    expect(asked).toHaveBeenCalledTimes(1);
    // No check is there yet: GitHub makes them a little later.
    usePulls.getState().set('new', view({ ...quiet, passed: 0 }));
    asked.mockResolvedValue({ type: 'PullRequest', view: view({ ...quiet, pending: 2 }) } as never);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(asked).toHaveBeenCalledTimes(2);
    await vi.advanceTimersByTimeAsync(60_000);
    expect(asked).toHaveBeenCalledTimes(3);
    stop();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(asked).toHaveBeenCalledTimes(3);
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('shows nothing when the core is older than the question', async () => {
    vi.spyOn(transport, 'request').mockRejectedValue(new Error('unknown variant'));
    await usePulls.getState().look('s');
    expect(usePulls.getState().views.s).toBeUndefined();
  });
});

describe('the showcase', () => {
  it('opens one, and cleans a text before it is sent', async () => {
    const t = new MockTransport();
    const { draft: made } = await t.request({ type: 'PreparePullRequest', session_id: 'demo-22' });
    const send = { repo: made.repo, from: made.from, base: made.base, head: made.head, branch: made.branch, files: [], texts: { title: 'T', body: 'In C:\\Users\\anna', message: '' }, open: true, draft: true };
    const first = await t.request({ type: 'SendPullRequest', session_id: 'demo-22', send });
    expect(first.view).toBeNull();
    const second = await t.request({ type: 'SendPullRequest', session_id: 'demo-22', send: { ...send, texts: first.cleaned! } });
    expect(second.view?.pull).toMatchObject({ number: 41, state: 'draft' });
  });
});
