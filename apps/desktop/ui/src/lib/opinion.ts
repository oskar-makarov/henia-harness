// What another engine says about a change, in words, and who can be asked. An opinion is
// shown next to the checks, never as one of them.
import type { EngineTarget } from '@protocol/EngineTarget';
import type { Review } from '@protocol/Review';
import type { SessionInfo } from '@protocol/SessionInfo';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { fmtCost, t } from '../i18n';
import { agentOn } from './agentPrefs';

/** Comments with their place; a review of an older core has the text only. */
export const findings = (r: Review) => r.findings ?? r.comments.map((text) => ({ text, path: undefined, line: undefined }));

/** Files changed since the reviewer read them. */
export const outdated = (r: Review) => !!r.changed_since || !!r.changed_during;

export type OpinionTone = 'work' | 'wait' | 'bad' | 'ok' | 'part' | 'none';

/** What the review says in one line, without who said it. `child`: the reviewer's session. */
export function opinionText(r: Review, child?: SessionInfo): { tone: OpinionTone; text: string } {
  if (r.running) {
    if (child?.state === 'waiting_for_user') return { tone: 'wait', text: t('opinion.asks') };
    if (child?.state === 'waiting_for_limit' || child?.state === 'needs_balance') return { tone: 'wait', text: t('opinion.limit') };
    return { tone: 'work', text: t('opinion.running') };
  }
  if (r.error) return r.error === 'Stopped.' ? { tone: 'none', text: t('opinion.stopped') } : { tone: 'bad', text: t('opinion.failed') };
  const count = findings(r).length;
  if (r.verdict === 'approve') return { tone: 'ok', text: count ? t('opinion.approveNotes', { count }) : t('opinion.approve') };
  if (r.verdict === 'changes') return { tone: 'part', text: count ? t('opinion.changes', { count }) : t('opinion.changesPlain') };
  return { tone: 'none', text: t('opinion.unclear') };
}

/** The latest review for the folded card: running, or with a result. */
export const shownOpinion = (e: TaskEvidence) => e.reviews?.find((r) => r.running || !r.error);

export const priceText = (r: Review) => (r.cost_usd === null || r.cost_usd === undefined ? t('opinion.noPrice') : fmtCost(r.cost_usd));

/** The comments as a message to the engine that wrote the change. */
export function authorMessage(r: Review): string {
  const lines = findings(r).map((f) => `- ${f.path ? `${f.path}${f.line ? `:${f.line}` : ''} ` : ''}${f.text}`);
  return [t('opinion.message', { engine: r.engine_label }), r.summary, lines.join('\n'), t('opinion.messageEnd')].filter(Boolean).join('\n\n');
}

export interface Reviewer {
  key: string;
  target: EngineTarget['target'];
  label: string;
  note: string | null;
  provider: string | null;
  author: boolean;
  limited: number | null;
  /** Reviews unless another one is picked. */
  first: boolean;
}

/**
 * Who can review: every agent the user left on, and one model per provider. `known` is
 * false for a core that does not tell the writer from the others.
 */
export function reviewers(targets: EngineTarget[], e: TaskEvidence, def: { provider_id: string; model: string } | null): { known: boolean; rows: Reviewer[] } {
  const known = targets.some((x) => x.author || x.reviewer) || e.engines.some((x) => x.key);
  const rows = new Map<string, Reviewer>();
  const rank = (x: EngineTarget) => (x.reviewer ? 3 : x.author ? 0 : x.target.kind === 'henia' && def?.provider_id === x.target.provider_id && def.model === x.target.model ? 2 : 1);
  const ranks = new Map<string, number>();
  for (const x of targets) {
    if (x.target.kind === 'inherit' || (x.target.kind === 'agent' && !agentOn(x.target.agent_id))) continue;
    const key = x.target.kind === 'agent' ? `agent:${x.target.agent_id}` : `henia:${x.target.provider_id}`;
    if ((ranks.get(key) ?? -1) >= rank(x)) continue;
    ranks.set(key, rank(x));
    rows.set(key, {
      key, target: x.target, label: x.label, note: null, provider: x.target.kind === 'henia' ? x.target.provider_id : null,
      author: !!x.author, limited: x.limited_until, first: !!x.reviewer,
    });
  }
  const list = [...rows.values()];
  // The core's pick may be an agent the user switched off here: the next one then.
  if (!list.some((r) => r.first)) {
    const next = list.find((r) => !r.author && r.limited === null) ?? list.find((r) => !r.author);
    if (next) next.first = true;
  }
  return { known, rows: list };
}
