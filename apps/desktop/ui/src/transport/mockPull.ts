// Invented pull requests for the showcase and the tests. `?pull=` picks what the project
// lacks or how the request stands.
import type { Command } from '@protocol/Command';
import type { PullRequest } from '@protocol/PullRequest';
import type { PullRequestBlock } from '@protocol/PullRequestBlock';
import type { PullRequestDraft } from '@protocol/PullRequestDraft';
import type { PullRequestView } from '@protocol/PullRequestView';
import type { ResponseData } from '@protocol/ResponseData';

const BLOCKS: PullRequestBlock[] = ['no_git', 'no_commit', 'no_remote', 'no_gh', 'signed_out', 'no_access', 'offline'];

const pull = (over: Partial<PullRequest>): PullRequest => ({
  number: 128, url: 'https://github.com/acme/parser/pull/128', title: 'Parser errors name the line and the column', repo: 'acme/parser', base: 'main', branch: 'parser-errors',
  state: 'draft', conflicts: false, passed: 5, pending: 0, skipped: 1, unread: 0, failed: [], review: null, remarks: [], outside: 0, ...over,
});

export const demoPull = pull({
  passed: 4,
  failed: [
    { name: 'CI / test (windows)', url: 'https://github.com/acme/parser/runs/9001', log: true },
    { name: 'preview deploy', url: 'https://preview.example/builds/77', log: false },
  ],
  review: 'changes_requested',
  remarks: [
    { author: 'robin', path: 'crates/parser/src/render.rs', line: 42, text: 'The caret is off by one after a tab. Count the width of the tab here, not one character.', url: null },
    { author: 'sam', path: null, line: null, text: 'Please add a test for a line with wide characters before this goes in.', url: null },
  ],
  outside: 1,
});

const STATES: Record<string, PullRequest> = {
  running: pull({ passed: 2, pending: 3, skipped: 0 }),
  passed: pull({ state: 'open', review: 'approved' }),
  conflicts: pull({ conflicts: true }),
  merged: pull({ state: 'merged' }),
};

const demoDraft: PullRequestDraft = {
  block: null, repo: 'acme/website', from: 'acme/website', public: true, base: 'main', branch: 'henia/fix-the-docs-button', new_branch: true, head: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678',
  changes: [
    { path: 'src/landing/Cards.tsx', status: 'modified', stamp: '1', picked: true },
    { path: 'src/landing/Hero.css', status: 'modified', stamp: '2', picked: true },
    { path: '.env.local', status: 'added', stamp: '3', picked: false },
    { path: 'notes/ideas.md', status: 'added', stamp: '4', picked: false },
  ],
  more_changes: 0, commits: [], files: [], title: 'Fix the docs button in the hero', template: null, number: null,
};

export class PullMock {
  private views = new Map<string, PullRequestView>();
  private readonly asked = typeof location === 'undefined' ? null : new URLSearchParams(location.search).get('pull');

  private view(session: string): PullRequestView {
    const none: PullRequestView = { pull: null, block: null, error: null, checked_at: null, ahead: 0, changed: 0 };
    if (!this.views.has(session)) {
      const now = Date.now() - 60_000;
      const shown = STATES[this.asked ?? ''] ?? demoPull;
      this.views.set(session, session === 'demo-24' ? { ...none, pull: shown, checked_at: now, ahead: shown === demoPull ? 1 : 0, changed: shown === demoPull ? 2 : 0, block: this.asked === 'offline' ? 'offline' : null } : none);
    }
    return this.views.get(session)!;
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'GetPullRequest':
        return { type: 'PullRequest', view: this.view(cmd.session_id) };
      case 'PreparePullRequest': {
        const block = BLOCKS.find((b) => b === this.asked);
        const number = this.view(cmd.session_id).pull?.number ?? null;
        return { type: 'PullRequestDraft', draft: { ...demoDraft, block: block ?? null, ...(number && { number, repo: 'acme/parser', from: 'acme/parser', branch: 'parser-errors', new_branch: false }) } };
      }
      case 'SendPullRequest': {
        const before = this.view(cmd.session_id);
        if (cmd.send.texts.body.includes('C:\\Users\\')) return { type: 'PullRequestSent', view: null, cleaned: { ...cmd.send.texts, body: cmd.send.texts.body.replace(/C:\\Users\\\w+/g, '~') } };
        const next = cmd.send.open
          ? pull({ number: 41, url: 'https://github.com/acme/website/pull/41', title: cmd.send.texts.title, repo: cmd.send.repo, branch: cmd.send.branch, base: cmd.send.base, state: cmd.send.draft ? 'draft' : 'open', passed: 0, skipped: 0, pending: 4 })
          : { ...before.pull!, failed: [], pending: 6, passed: 0 };
        const view: PullRequestView = { pull: next, block: null, error: null, checked_at: Date.now(), ahead: 0, changed: 0 };
        this.views.set(cmd.session_id, view);
        return { type: 'PullRequestSent', view, cleaned: null };
      }
      case 'FixPullRequest':
        return { type: 'MessageAccepted', queue_id: null };
      default:
        return null;
    }
  }
}
