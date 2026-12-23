// What backs the result of a turn, in words: the headline of its card, its rows, and the
// card as Markdown for a pull request. The core decides the outcome; nothing here makes it
// look better than it is.
import type { EvidenceCheck } from '@protocol/EvidenceCheck';
import type { GateCheck } from '@protocol/GateCheck';
import type { GateRun } from '@protocol/GateRun';
import type { EvidenceGap } from '@protocol/EvidenceGap';
import type { EvidenceKind } from '@protocol/EvidenceKind';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { fmtCost, fmtDuration, fmtMessageTime, t, type Key } from '../i18n';
import { findings, opinionText, outdated } from './opinion';
import { credentialName } from './secrets';

/** `unsure`: good when the turn ended, not compared with the files since. */
export type Tone = 'ok' | 'unsure' | 'part' | 'bad' | 'old' | 'none';

/** Whether the core compared the record with the files as they are now. */
export const isCompared = (e: TaskEvidence) => e.changed_since !== null && e.changed_since !== undefined;

/** The one line of a folded card. */
export function headline(e: TaskEvidence): { tone: Tone; text: string } {
  // Good news holds for the files as they were; bad news and no news stay as they are.
  if (e.changed_since && (e.outcome === 'passed' || e.outcome === 'partial')) return { tone: 'old', text: t('evidence.passedThen') };
  const known = isCompared(e);
  switch (e.outcome) {
    case 'passed':
      return { tone: known ? 'ok' : 'unsure', text: t('evidence.passed') };
    case 'partial':
      return { tone: known ? 'part' : 'unsure', text: t('evidence.partial') };
    case 'failed':
      return { tone: 'bad', text: t('evidence.failed') };
    case 'stale':
      return { tone: 'old', text: t('evidence.stale') };
    case 'unverified':
      return { tone: 'none', text: t('evidence.unverified') };
  }
}

/**
 * The number after the headline: how many of the checks passed, and how many failed when
 * some did. A comparison of screens that differ is neither. Nothing where the headline is
 * about the time of the checks.
 */
export function countOf(e: TaskEvidence): { n: number; total: number } | null {
  const checks = e.checks.filter((c) => c.result !== 'changed');
  const { tone } = headline(e);
  if (!checks.length || tone === 'old' || tone === 'none') return null;
  const wanted = tone === 'bad' ? 'failed' : 'passed';
  return { n: checks.filter((c) => !c.stale && c.result === wanted).length, total: checks.length };
}

/**
 * The gate's own check behind each line, for what it left to look at, and the ones no line
 * stands for (a command that was not found, or two of the same name): nothing is lost.
 */
export function gateDetails(e: TaskEvidence, gate: GateRun | undefined): { of: (GateCheck | null)[]; rest: GateCheck[] } {
  const seen = (gate?.checks ?? []).filter((g) => g.output || g.result);
  const kind = { layout: 'ui_check', visual: 'visual' } as const;
  const of = e.checks.map((c) => {
    if (c.source !== 'gate') return null;
    const found = c.kind === 'layout' || c.kind === 'visual'
      ? seen.filter((g) => g.kind === kind[c.kind as keyof typeof kind])
      : (gate?.checks ?? []).filter((g) => g.kind === 'command' && g.name.trim() === c.name);
    return found.length === 1 && seen.includes(found[0]) ? found[0] : null;
  });
  return { of, rest: seen.filter((g) => !of.includes(g)) };
}

export const KIND: Record<EvidenceKind, Key> = {
  test: 'evidence.kind.test', types: 'evidence.kind.types', lint: 'evidence.kind.lint', build: 'evidence.kind.build',
  command: 'gate.kind.command', layout: 'gate.kind.ui_check', visual: 'gate.kind.visual',
};

/** How a check ended, with what makes it count less. */
export function checkText(c: EvidenceCheck): string {
  const parts: string[] = [];
  if (c.result === 'changed') parts.push(t('gate.screensChanged', { count: c.count ?? 0 }));
  else if (c.timed_out) parts.push(t('evidence.timedOut'));
  else if (c.kind === 'layout' && c.count) parts.push(t('gate.errors', { count: c.count }));
  else if (c.exit_code !== null && c.exit_code !== undefined) parts.push(t('gate.exit', { code: String(c.exit_code) }));
  else parts.push(t(c.result === 'passed' ? 'gate.ok' : 'gate.red'));
  if (c.source === 'agent_log') parts.push(t('evidence.agentLog'));
  if (c.stale) parts.push(t('evidence.outdated'));
  return parts.join(', ');
}

const GAP: Record<EvidenceGap['kind'], Key> = {
  not_run: 'evidence.gap.notRun', not_allowed: 'evidence.gap.notAllowed', no_exit_code: 'evidence.gap.noExitCode', exit_hidden: 'evidence.gap.exitHidden',
  background: 'evidence.gap.background', no_checks: 'evidence.gap.noChecks', no_tests: 'evidence.gap.noTests', not_seen: 'evidence.gap.notSeen',
  layout_failed: 'evidence.gap.layoutFailed', no_git: 'evidence.gap.noGit', restarted: 'evidence.gap.restarted', unfinished: 'evidence.gap.unfinished',
};

export const gapText = (g: EvidenceGap) => t(GAP[g.kind]);

/** "a1b2c3d on main, with uncommitted changes"; the short hash of the files outside git. */
export function stateText(e: TaskEvidence): string {
  if (!e.commit) return t('evidence.stateHash', { hash: e.state });
  const commit = e.commit.slice(0, 7);
  const at = e.branch ? t('evidence.commitOn', { commit, branch: e.branch }) : commit;
  return e.uncommitted ? `${at}, ${t('evidence.uncommitted', { hash: e.state })}` : at;
}

export const engineText = (e: TaskEvidence) => e.engines.map((x) => (x.model ? `${x.name}, ${x.model}` : x.name)).join(' → ');

/** Lines added and removed, as far as they are known. */
export function lineTotals(e: TaskEvidence): { added: number; removed: number } {
  return e.files.reduce((sum, f) => ({ added: sum.added + (f.added ?? 0), removed: sum.removed + (f.removed ?? 0) }), { added: 0, removed: 0 });
}

// ---------- Markdown ----------

/** Files listed in the copy; the rest is a number. */
const MAX_FILES = 40;

/**
 * Takes out what must not be published: credentials, mail addresses, folders of this
 * computer. The core did the first and the last already; a copy goes to strangers.
 */
export function publicText(text: string): string {
  return text
    .replace(/(["'])(?:[A-Za-z]:[\\/]|\\\\|\/(?:home|Users|root|mnt|private)\/)([^"'\n]*)\1/g, (_, q: string, rest: string) => `${q}.../${rest.split(/[\\/]/).filter(Boolean).at(-1) ?? ''}${q}`)
    .replace(/(^|[\s=(<`:,])(?:[A-Za-z]:[\\/]|\\\\|\/(?:home|Users|root|mnt|private)\/)([^\s"'`;|&<>),]*)/g, (_, before: string, rest: string) => `${before}.../${rest.split(/[\\/]/).filter(Boolean).at(-1) ?? ''}`)
    .replace(/[\w.+-]+@[\w-]+(?:\.[\w-]+)+/g, '[email]')
    .replace(/[^\s"'`=,;()]+/g, (word) => (isCredential(word) ? '***' : word));
}

/** A known kind of key, or a long random word; a long path or branch name is not one. */
function isCredential(word: string): boolean {
  const name = credentialName(word);
  return !!name && !(name === 'API_KEY' && /[/.\\]/.test(word));
}

/** Prose as it is, with nothing in it read as Markdown, a mention or a reference. */
export function prose(text: string): string {
  return publicText(text)
    .replace(/\s+/g, ' ')
    .trim()
    .replace(/[\\`*_[\]<>|~]/g, '\\$&')
    .replace(/[@#](?=\w)/g, '$&\u200b');
}

/** A code span, whatever backticks are inside. */
function code(text: string): string {
  const clean = publicText(text).replace(/\s+/g, ' ').trim();
  const longest = Math.max(0, ...[...clean.matchAll(/`+/g)].map((m) => m[0].length));
  const fence = '`'.repeat(longest + 1);
  return longest ? `${fence} ${clean} ${fence}` : `${fence}${clean}${fence}`;
}

/** The card for the description of a pull request. */
export function evidenceMarkdown(e: TaskEvidence): string {
  const out: string[] = [`### ${t('evidence.title')}: ${headline(e).text}`];
  if (e.request) out.push(`> ${prose(e.request)}`);
  const section = (title: Key, lines: string[]) => lines.length && out.push(`**${t(title)}**\n\n${lines.map((l) => `- ${l}`).join('\n')}`);
  section('evidence.checks', e.checks.map((c) => {
    const name = c.name ? ` ${code(c.name)}` : '';
    const where = c.cwd ? ` (${code(c.cwd)})` : '';
    return `${t(KIND[c.kind])}:${name}${where} ${name ? '- ' : ''}${checkText(c)}${c.duration_ms >= 1000 ? `, ${fmtDuration(c.duration_ms)}` : ''}`;
  }));
  section('evidence.unverified', e.gaps.map((g) => (g.name ? `${code(g.name)}: ${gapText(g)}` : gapText(g))));
  section('opinion.titlePublic', (e.reviews ?? []).filter((r) => !r.running && !r.error).map((r) => {
    const head = `${prose(r.engine_label)}: ${opinionText(r).text}${outdated(r) ? `, ${t('opinion.outdated')}` : ''}${r.summary ? `. ${prose(r.summary)}` : ''}`;
    return [head, ...findings(r).map((f) => `  - ${f.path ? `${code(`${f.path}${f.line ? `:${f.line}` : ''}`)} ` : ''}${prose(f.text)}`)].join('\n');
  }));
  const files = e.files.slice(0, MAX_FILES).map((f) => {
    const lines = f.added !== null && f.added !== undefined ? ` +${f.added} -${f.removed ?? 0}` : '';
    return `${code(f.path)}${f.status === 'modified' ? '' : ` (${t(f.status === 'added' ? 'evidence.fileAdded' : 'evidence.fileDeleted')})`}${lines}`;
  });
  if (e.files_total > files.length) files.push(t('evidence.moreFiles', { count: e.files_total - files.length }));
  section('evidence.files', files);
  const shots = e.shots.map((s) => t('tool.imageSize', { width: s.width, height: s.height }));
  const facts = [
    shots.length ? `${t('evidence.shots')}: ${shots.join(', ')}` : null,
    e.engines.length ? `${t('evidence.engine')}: ${prose(engineText(e))}` : null,
    e.cost !== null && e.cost !== undefined ? `${t('evidence.cost')}: ${fmtCost(e.cost)}` : null,
    `${t('evidence.state')}: ${prose(stateText(e))}, ${fmtMessageTime(e.at)}`,
  ];
  out.push(facts.filter(Boolean).join('  \n'));
  if (e.changed_since || !isCompared(e)) out.push(`_${t(e.changed_since ? 'evidence.changedSince' : 'evidence.unknownNow')}_`);
  return `${out.join('\n\n')}\n`;
}
