// Tasks: what the editor and the lists need besides the protocol. A friendly schedule
// (weekdays and times) to a cron line and back, the words of a schedule, `/loop` and
// `/schedule` arguments, and a fallback chain read from a sentence such as "if Codex hits
// its limit use Claude Code".
import type { RunTarget } from '@protocol/RunTarget';
import type { EventSource } from '@protocol/EventSource';
import type { Schedule } from '@protocol/Schedule';
import type { ScheduleKind } from '@protocol/ScheduleKind';
import { localeTag, t } from '../i18n';
import { fmtSpan } from './format';
import type { Choice } from './engines';

/** The same key as `targetKey` of engines.ts, without loading the store. */
const targetKey = (target: RunTarget) =>
  target.kind === 'henia' ? `henia:${target.provider_id}:${target.model}` : target.kind === 'agent' ? `agent:${target.agent_id}` : 'inherit';

/** Monday first, as a week is read; the numbers are cron's (0 is Sunday). */
export const WEEK = [1, 2, 3, 4, 5, 6, 0] as const;

export interface Times {
  /** Cron weekdays, 0 to 6. */
  days: number[];
  /** `HH:MM`, sorted. */
  times: string[];
}

const pad = (n: number) => String(n).padStart(2, '0');

/** `09:00, 18:30` as times of day; `null` when one of them is not a time. */
export function parseTimes(text: string): string[] | null {
  const parts = text.split(/[\s,;]+/).filter(Boolean);
  if (!parts.length) return null;
  const out: string[] = [];
  for (const part of parts) {
    const m = /^(\d{1,2})(?:[:.h](\d{2}))?$/.exec(part);
    if (!m) return null;
    const h = Number(m[1]);
    const min = Number(m[2] ?? 0);
    if (h > 23 || min > 59) return null;
    const time = `${pad(h)}:${pad(min)}`;
    if (!out.includes(time)) out.push(time);
  }
  return out.sort();
}

function daysField(days: number[]): string {
  const set = [...new Set(days)].sort((a, b) => a - b);
  if (set.length === 7 || set.length === 0) return '*';
  if (set.join(',') === '1,2,3,4,5') return '1-5';
  return set.join(',');
}

/**
 * Weekdays and times as one cron line. Cron crosses its minute and hour lists, so all the
 * times share their minutes; `null` when they do not.
 */
export function toCron({ days, times }: Times): string | null {
  if (!times.length) return null;
  const minutes = new Set(times.map((x) => x.slice(3)));
  if (minutes.size !== 1) return null;
  const hours = times.map((x) => Number(x.slice(0, 2)));
  return `${Number([...minutes][0])} ${hours.join(',')} * * ${daysField(days)}`;
}

function expand(field: string, min: number, max: number): number[] | null {
  if (field === '*') return Array.from({ length: max - min + 1 }, (_, i) => i + min);
  const out: number[] = [];
  for (const part of field.split(',')) {
    const range = /^(\d+)(?:-(\d+))?$/.exec(part);
    if (!range) return null;
    const a = Number(range[1]);
    const b = Number(range[2] ?? range[1]);
    if (a < min || b > max || a > b) return null;
    for (let n = a; n <= b; n++) out.push(n);
  }
  return out;
}

/** A cron line the friendly editor can show, or `null` for one it cannot. */
export function fromCron(expr: string): Times | null {
  const f = expr.trim().split(/\s+/);
  if (f.length !== 5 || f[2] !== '*' || f[3] !== '*') return null;
  if (!/^\d+$/.test(f[0])) return null;
  const hours = expand(f[1], 0, 23);
  const days = expand(f[4], 0, 7);
  if (!hours || !days) return null;
  const minute = Number(f[0]);
  if (minute > 59) return null;
  return {
    days: [...new Set(days.map((d) => d % 7))].sort((a, b) => a - b),
    times: hours.map((h) => `${pad(h)}:${pad(minute)}`).sort(),
  };
}

/** A rough check of a raw cron line; the core has the last word. */
export const cronLooksValid = (expr: string) => /^\s*(\S+\s+){4}\S+\s*$/.test(expr) && /^[\d*/,\-\s]+$/.test(expr);

const dayName = (d: number) => new Intl.DateTimeFormat(localeTag(), { weekday: 'short' }).format(new Date(2026, 10, 15 + d));
export { dayName };

/** What can start a task, as the editor lists it. */
export const EVENTS: readonly EventSource[] = ['ci_failed', 'pull_request', 'review_comment', 'webhook'];
export const eventName = (x: EventSource) => t(`task.event.${x}`);

/** What a watching task says in place of its next time. */
export function watchText(s: Schedule): string {
  const w = s.watch;
  if (w?.block || w?.error) return t('task.watchStopped');
  if (w?.waiting) return t('task.eventsWait', { count: w.waiting });
  return w?.ready ? t('task.watching') : t('task.watchStarts');
}

/** How a task's schedule reads in a list: "every 2 h", "Mon to Fri at 09:00", "loop". */
export function describeKind(kind: ScheduleKind): string {
  switch (kind.type) {
    case 'every':
      return t('task.everySpan', { span: fmtSpan(kind.minutes * 60_000) });
    case 'self_paced':
      return t('task.loopSpan', { min: fmtSpan(kind.min_minutes * 60_000), max: fmtSpan(kind.max_minutes * 60_000) });
    case 'once':
      return t('task.once');
    case 'event':
      return t('task.onEvents', { events: EVENTS.filter((x) => kind.on.includes(x)).map(eventName).join(', ') }) + (kind.branch ? ` · ${kind.branch}` : '');
    case 'cron': {
      const times = fromCron(kind.expr);
      if (!times) return t('task.cronRaw', { expr: kind.expr });
      const all = times.days.length === 7;
      const work = times.days.join(',') === '1,2,3,4,5';
      const days = all ? t('task.daily') : work ? t('task.weekdays') : WEEK.filter((d) => times.days.includes(d)).map(dayName).join(', ');
      return t('task.atTimes', { days, times: times.times.join(', ') });
    }
  }
}

/** The name a task shows: its own, else the start of its prompt. */
export const taskName = (s: Schedule) => s.name || s.prompt.split('\n')[0];

/** A span such as `5m`, `2h`, `1d`, `90 min`, `2 часа`, in minutes. */
export function parseSpan(text: string): number | null {
  const m = /^(\d+(?:[.,]\d+)?)\s*([a-zа-я]*)$/i.exec(text.trim());
  if (!m) return null;
  const n = Number(m[1].replace(',', '.'));
  const unit = m[2].toLowerCase();
  if (!(n > 0)) return null;
  if (!unit || /^(m|min|mins|minute|minutes|мин|минут|минуты|минута|м)$/.test(unit)) return Math.round(n);
  if (/^(h|hr|hrs|hour|hours|ч|час|часа|часов)$/.test(unit)) return Math.round(n * 60);
  if (/^(d|day|days|д|день|дня|дней)$/.test(unit)) return Math.round(n * 1440);
  return null;
}

/** `/loop 2h check the deploy` or `/loop check the deploy` (the agent picks its pace). */
export function parseLoop(arg: string): { minutes: number | null; prompt: string } {
  const text = arg.trim();
  const words = text.split(/\s+/);
  // `2h`, `every 2h`, `2 hours`.
  for (const take of [3, 2, 1]) {
    const head = words.slice(0, take).join(' ').replace(/^(every|каждые|каждый|каждую)\s+/i, '');
    const minutes = parseSpan(head);
    if (minutes) return { minutes, prompt: words.slice(take).join(' ') };
  }
  return { minutes: null, prompt: text };
}

// ---------- A chain of engines from a sentence ----------

/** Words that make a sentence about what to do when an engine fails. */
const FALLBACK =
  /(limit|quota|run[s]? out|balance|credit|money|unavailable|is down|fails?|otherwise|fallback|switch|then use|instead|лимит|квот|кончит|законч|баланс|деньг|кредит|недоступ|не работ|упад|иначе|переключ|используй|вместо|límite|saldo|crédit|limite|guthaben|余额|限额|حد|رصيد)/i;

interface Alias {
  text: string;
  choice: Choice;
  /** A model's own name beats its provider's. */
  weight: number;
}

function aliases(choices: Choice[]): Alias[] {
  const out: Alias[] = [];
  for (const choice of choices) {
    const target = choice.target;
    if (target.kind === 'agent') {
      out.push({ text: choice.label.toLowerCase(), choice, weight: 2 });
      out.push({ text: target.agent_id.toLowerCase(), choice, weight: 2 });
      // "Claude Code" is also said as "Claude", "Gemini CLI" as "Gemini".
      const first = choice.label.split(/\s+/)[0].toLowerCase();
      if (first.length > 3) out.push({ text: first, choice, weight: 1 });
    } else if (target.kind === 'henia') {
      const [provider, model] = choice.label.split(' · ');
      out.push({ text: target.model.toLowerCase(), choice, weight: 3 });
      const short = target.model.split('/').pop()!.toLowerCase();
      if (short.length > 2) out.push({ text: short, choice, weight: 3 });
      if (model) out.push({ text: model.toLowerCase(), choice, weight: 3 });
      if (provider) out.push({ text: provider.toLowerCase(), choice, weight: 0 });
    }
  }
  return out.filter((a) => a.text.length > 1);
}

const isWordChar = (c: string | undefined) => !!c && /[\p{L}\p{N}_]/u.test(c);

/**
 * The engines a sentence names, in the order it names them, when it is about what to do
 * when one fails: "If Codex hits its limit, use Claude Code, then OpenRouter gpt-5". At
 * least two engines, or nothing. The user confirms the result.
 */
export function chainFromText(text: string, choices: Choice[]): RunTarget[] {
  const lower = text.toLowerCase();
  if (!FALLBACK.test(lower)) return [];
  const found: { at: number; end: number; alias: Alias }[] = [];
  for (const alias of aliases(choices)) {
    let from = 0;
    for (;;) {
      const at = lower.indexOf(alias.text, from);
      if (at < 0) break;
      const end = at + alias.text.length;
      if (!isWordChar(lower[at - 1]) && !isWordChar(lower[end])) found.push({ at, end, alias });
      from = at + 1;
    }
  }
  // Longer and more specific names first; a shorter one inside a taken span is dropped.
  found.sort((a, b) => b.end - b.at - (a.end - a.at) || b.alias.weight - a.alias.weight || a.at - b.at);
  const taken: typeof found = [];
  for (const f of found) {
    const inside = taken.find((x) => f.at < x.end && x.at < f.end);
    if (!inside) {
      taken.push(f);
      continue;
    }
    // A provider name followed by its model counts once, as the model.
    if (inside.alias.weight === 0 && f.alias.weight > 0) taken.splice(taken.indexOf(inside), 1, f);
  }
  taken.sort((a, b) => a.at - b.at);
  // "OpenRouter model gpt-5": the provider and its model next to each other are one engine.
  const merged: Alias[] = [];
  for (let i = 0; i < taken.length; i++) {
    const cur = taken[i];
    const next = taken[i + 1];
    if (cur.alias.weight === 0 && next && next.alias.weight > 0 && next.at - cur.end < 12 && targetProvider(next.alias.choice) === targetProvider(cur.alias.choice)) continue;
    merged.push(cur.alias);
  }
  const chain: RunTarget[] = [];
  for (const alias of merged) {
    const target = alias.choice.target;
    if (!chain.some((x) => targetKey(x) === targetKey(target))) chain.push(target);
  }
  return chain.length >= 2 ? chain : [];
}

const targetProvider = (c: Choice) => (c.target.kind === 'henia' ? c.target.provider_id : null);

/** The label of a target among the choices, or what the target itself says. */
export function targetLabel(target: RunTarget, choices: Choice[]): string {
  const found = choices.find((c) => targetKey(c.target) === targetKey(target));
  if (found) return found.label;
  if (target.kind === 'agent') return target.agent_id;
  if (target.kind === 'henia') return target.model;
  return '';
}
