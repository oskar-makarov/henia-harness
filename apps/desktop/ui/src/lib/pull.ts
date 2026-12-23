// The pull request of a session's branch: how it stands in one or two words, the text of a
// new one, and when to look again. The core asks GitHub and keeps the pauses between looks.
import { create } from 'zustand';
import type { PullRequest } from '@protocol/PullRequest';
import type { PullRequestBlock } from '@protocol/PullRequestBlock';
import type { PullRequestDraft } from '@protocol/PullRequestDraft';
import type { PullRequestView } from '@protocol/PullRequestView';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { t, type Key } from '../i18n';
import { transport } from '../transport';
import { evidenceMarkdown, prose } from './evidence';

export type PullTone = 'bad' | 'warn' | 'run' | 'ok' | 'calm';

/** What needs the user first; then what goes on; then how far it is. */
export function pullStatus(p: PullRequest): { tone: PullTone; icon: string; text: string } {
  if (p.state === 'merged') return { tone: 'calm', icon: 'check', text: t('pull.merged') };
  if (p.state === 'closed') return { tone: 'calm', icon: 'x', text: t('pull.closed') };
  if (p.conflicts) return { tone: 'bad', icon: 'alert', text: t('pull.conflicts') };
  if (p.failed.length) return { tone: 'bad', icon: 'x', text: t('pull.ciFailed') };
  if (p.remarks.length) return { tone: 'warn', icon: 'chat', text: t('pull.remarks', { count: p.remarks.length }) };
  if (p.pending) return { tone: 'run', icon: 'clock', text: t('pull.ciRuns') };
  if (p.state === 'draft') return { tone: 'calm', icon: 'pencil', text: t('pull.draft') };
  if (p.review === 'approved') return { tone: 'ok', icon: 'check', text: t('pull.approved') };
  // Checks that were not read could be red.
  if (p.passed && !p.unread) return { tone: 'ok', icon: 'check', text: t('pull.ciPassed') };
  return { tone: 'calm', icon: 'pull', text: t('pull.open') };
}

export const isOpen = (p: PullRequest | null | undefined): p is PullRequest => !!p && (p.state === 'open' || p.state === 'draft');

/** "3 passed, 1 failed, 2 running" */
export function checksText(p: PullRequest): string {
  const parts = [
    p.passed && t('pull.nPassed', { count: p.passed }),
    p.failed.length && t('pull.nFailed', { count: p.failed.length }),
    p.pending && t('pull.nRunning', { count: p.pending }),
    p.skipped && t('pull.nSkipped', { count: p.skipped }),
    p.unread && t('pull.nUnread', { count: p.unread }),
  ].filter(Boolean);
  return parts.length ? parts.join(', ') : t('pull.noChecks');
}

export const BLOCK: Record<PullRequestBlock, { title: Key; text: Key; command?: string; url?: string }> = {
  no_git: { title: 'pull.block.noGit', text: 'pull.block.noGitText' },
  no_commit: { title: 'pull.block.noCommit', text: 'pull.block.noCommitText' },
  no_remote: { title: 'pull.block.noRemote', text: 'pull.block.noRemoteText' },
  no_gh: { title: 'pull.block.noGh', text: 'pull.block.noGhText', url: 'https://cli.github.com' },
  signed_out: { title: 'pull.block.signedOut', text: 'pull.block.signedOutText', command: 'gh auth login' },
  no_access: { title: 'pull.block.noAccess', text: 'pull.block.noAccessText', command: 'gh auth status' },
  offline: { title: 'pull.block.offline', text: 'pull.block.offlineText' },
};

/** Where the card of the last turn and the pull request are about different files. */
export function cardGaps(files: string[], e: TaskEvidence): string[] {
  // The card lists only a part of its files: what it covers is not known.
  if (e.files_total > e.files.length) return [t('pull.cardSome')];
  // The card counts from the project, the pull request from the repository around it.
  const same = (f: string, path: string) => f === path || f.endsWith(`/${path}`);
  const more = files.filter((f) => !e.files.some((x) => same(f, x.path))).length;
  const left = e.files.filter((x) => !files.some((f) => same(f, x.path))).length;
  return [more && t('pull.cardPart', { count: more }), left && t('pull.cardLeft', { count: left })].filter((s) => !!s) as string[];
}

/** The description to start from: the project's template, or the commits, then the card. */
export function pullBody(draft: PullRequestDraft, picked: string[], evidence: TaskEvidence | null): string {
  const parts: string[] = [];
  if (draft.template) parts.push(draft.template);
  else if (draft.commits.length > 1) parts.push(draft.commits.map((c) => `- ${prose(c)}`).join('\n'));
  if (evidence) {
    parts.push(evidenceMarkdown(evidence).trim());
    for (const gap of cardGaps([...new Set([...draft.files, ...picked])], evidence)) parts.push(`_${gap}_`);
    parts.push(t('pull.madeWith', { henia: '[Henia](https://henia.tech)' }));
  }
  return parts.join('\n\n');
}

// ---------- Looking ----------

const RUNNING_MS = 60_000;
const QUIET_MS = 5 * 60_000;

/** Until the next look, or `null` when only an event brings one. */
export function nextLook(view: PullRequestView | undefined): number | null {
  // The core asks less and less often after failures; asking the core costs nothing.
  if (view && (view.block === 'offline' || view.error)) return QUIET_MS;
  if (!isOpen(view?.pull)) return null;
  return view.pull.pending ? RUNNING_MS : QUIET_MS;
}

interface PullStore {
  views: Record<string, PullRequestView>;
  dialog: { session: string; kind: 'details' | 'compose' } | null;
  show(session: string, kind: 'details' | 'compose'): void;
  close(): void;
  set(session: string, view: PullRequestView): void;
  look(session: string, now?: boolean): Promise<void>;
}

export const usePulls = create<PullStore>((set) => ({
  views: {},
  dialog: null,
  show: (session, kind) => set({ dialog: { session, kind } }),
  close: () => set({ dialog: null }),
  set: (session, view) => set((s) => ({ views: { ...s.views, [session]: view } })),
  async look(session, now = false) {
    // An older core does not know the question: nothing is shown then.
    const answer = await transport.request({ type: 'GetPullRequest', session_id: session, now }).catch(() => null);
    if (answer) set((s) => ({ views: { ...s.views, [session]: answer.view } }));
  },
}));

/** Looks while the session is on the screen: now, after each turn, when the window comes back, and now and then. */
export function watchPull(session: string): () => void {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let live = true;
  let looking = false;
  const plan = (wait: number | null) => {
    clearTimeout(timer);
    if (live && wait !== null) timer = setTimeout(() => void look(), wait);
  };
  const look = async () => {
    clearTimeout(timer);
    if (looking || document.visibilityState !== 'visible') return;
    looking = true;
    await usePulls.getState().look(session);
    looking = false;
    plan(nextLook(usePulls.getState().views[session]));
  };
  void look();
  // Sent or refreshed from a window: GitHub starts the checks a little later.
  const changed = usePulls.subscribe((now, before) => {
    if (!looking && now.views[session] !== before.views[session]) plan(isOpen(now.views[session]?.pull) ? RUNNING_MS : null);
  });
  const off = transport.subscribe((id, e) => { if (id === session && e.type === 'TurnFinished') void look(); });
  const back = () => void look();
  document.addEventListener('visibilitychange', back);
  return () => {
    live = false;
    clearTimeout(timer);
    off();
    changed();
    document.removeEventListener('visibilitychange', back);
  };
}
