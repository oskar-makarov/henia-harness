import { describe, expect, it } from 'vitest';
import type { RunTarget } from '@protocol/RunTarget';
import type { Schedule } from '@protocol/Schedule';
import { task } from '../transport/scenarios';
import { chainFromText, describeKind, fromCron, parseLoop, parseSpan, parseTimes, toCron, watchText } from './tasks';
import type { Choice } from './engines';
import { setLocale } from '../i18n';

const agent = (id: string, label: string): Choice => ({ target: { kind: 'agent', agent_id: id, model: null }, label });
const model = (provider: string, name: string, id: string, label = name): Choice => ({ target: { kind: 'henia', provider_id: provider, model: id }, label: `${label} · ${name}` });

const choices: Choice[] = [
  agent('codex', 'Codex'),
  agent('claude-code', 'Claude Code'),
  agent('gemini', 'Gemini CLI'),
  model('or', 'GPT-5', 'openai/gpt-5', 'OpenRouter'),
  model('or', 'Kimi K2', 'moonshotai/kimi-k2', 'OpenRouter'),
  model('venice', 'Llama 3.3 70B', 'llama-3.3-70b', 'Venice'),
];

const ids = (chain: RunTarget[]) => chain.map((t) => (t.kind === 'agent' ? t.agent_id : t.kind === 'henia' ? t.model : ''));

describe('a chain of engines from a sentence', () => {
  it('reads English and Russian', () => {
    expect(ids(chainFromText('Check the build. If Codex hits its limit use Claude Code', choices))).toEqual(['codex', 'claude-code']);
    expect(ids(chainFromText('Проверь сборку. Если у Codex кончится лимит, используй Claude Code, а потом OpenRouter gpt-5', choices))).toEqual(['codex', 'claude-code', 'openai/gpt-5']);
    expect(ids(chainFromText('when the balance runs out on venice llama-3.3-70b switch to kimi-k2', choices))).toEqual(['llama-3.3-70b', 'moonshotai/kimi-k2']);
  });

  it('needs words about failing and two engines', () => {
    expect(chainFromText('Ask Codex and Claude Code to review this', choices)).toEqual([]);
    expect(chainFromText('If Codex hits its limit, stop', choices)).toEqual([]);
    expect(chainFromText('Если Codex недоступен, то Codex', choices)).toEqual([]);
  });

  it('takes a short name and keeps the order of mention', () => {
    expect(ids(chainFromText('Use Claude first; if it is unavailable, Gemini, otherwise Codex', choices))).toEqual(['claude-code', 'gemini', 'codex']);
  });
});

describe('times and cron', () => {
  it('turns weekdays and times into cron and back', () => {
    expect(parseTimes('9, 18:00')).toEqual(['09:00', '18:00']);
    expect(parseTimes('25:00')).toBeNull();
    expect(toCron({ days: [1, 2, 3, 4, 5], times: ['09:00', '18:00'] })).toBe('0 9,18 * * 1-5');
    expect(toCron({ days: [0, 1, 2, 3, 4, 5, 6], times: ['07:30'] })).toBe('30 7 * * *');
    expect(toCron({ days: [6, 0], times: ['10:00'] })).toBe('0 10 * * 0,6');
    expect(toCron({ days: [1], times: ['09:00', '18:30'] })).toBeNull();
    expect(fromCron('0 9,18 * * 1-5')).toEqual({ days: [1, 2, 3, 4, 5], times: ['09:00', '18:00'] });
    expect(fromCron('30 7 * * *')?.days).toHaveLength(7);
    expect(fromCron('*/15 * * * *')).toBeNull();
  });
});

describe('/loop arguments', () => {
  it('reads an interval or leaves the pace to the agent', () => {
    expect(parseSpan('2h')).toBe(120);
    expect(parseSpan('90 min')).toBe(90);
    expect(parseSpan('3 часа')).toBe(180);
    expect(parseLoop('5m check the deploy')).toEqual({ minutes: 5, prompt: 'check the deploy' });
    expect(parseLoop('every 2 hours check mail')).toEqual({ minutes: 120, prompt: 'check mail' });
    expect(parseLoop('check the deploy')).toEqual({ minutes: null, prompt: 'check the deploy' });
  });
});

describe('a task that events start', () => {
  const watching = (watch: Partial<NonNullable<Schedule['watch']>>, on: ('ci_failed' | 'webhook')[] = ['ci_failed']) =>
    task({ id: 'x', session_id: 's', prompt: 'p', next_run: 0, kind: { type: 'event', on, branch: 'dev', max_per_hour: 4 }, watch: { ready: true, block: null, error: null, waiting: 0, held: [], ...watch } });

  it('says what it waits for and why it cannot', async () => {
    await setLocale('en');
    expect(describeKind(watching({}, ['webhook', 'ci_failed']).kind)).toBe('On: Checks failed, Local webhook · dev');
    expect(watchText(watching({}))).toBe('Watching');
    expect(watchText(watching({ ready: false }))).toBe('Taking a first look');
    expect(watchText(watching({ waiting: 2 }))).toBe('2 events wait');
    expect(watchText(watching({ waiting: 2, block: 'offline' }))).toBe('Cannot watch now');
  });
});
