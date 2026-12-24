import { useEffect, useRef, useState } from 'react';
import type { LimitsPanel } from '@protocol/LimitsPanel';
import { Window } from './Money';
import type { Limits } from '@protocol/Limits';
import type { ProviderLimits } from '@protocol/ProviderLimits';
import type { UsageSummary } from '@protocol/UsageSummary';
import type { UsageReport, UsageTotals } from '../protocol/types';
import type { UsageGroup } from '@protocol/UsageGroup';
import type { FeedItem } from '../state/reducer';
import { useActive, useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { fmtCost, fmtNumber, fmtTokens, fmtWhen } from '../lib/format';
import { fmtDay } from '../i18n';
import { Icon, Menu } from './ui';
import { serviceShare } from '../lib/spend';

/** Tokens and cost of the finished turns of a session. Cost is unknown if no turn had pricing. */
export function sessionSpend(items: FeedItem[]) {
  let input = 0;
  let output = 0;
  let cost: number | null = null;
  let turns = 0;
  // Turns whose engine reported its tokens; the others count as unknown, not as zero.
  let measured = 0;
  for (const it of items) {
    if (it.type !== 'turn') continue;
    turns++;
    if (it.usage_known === false) continue;
    measured++;
    input += it.usage.prompt_tokens;
    output += it.usage.completion_tokens;
    if (it.cost !== null) cost = (cost ?? 0) + it.cost;
  }
  return { input, output, cost, turns, measured };
}

/**
 * Asks the core once per key. `undefined` while loading, `null` when the core does not
 * answer: the UI then says there is no data rather than show a number it does not have.
 */
function useCore<T>(key: string | null, load: () => Promise<T>): T | null | undefined {
  const [value, setValue] = useState<{ key: string | null; data: T | null } | undefined>(undefined);
  // The loader is a fresh arrow each render: the key decides when to ask again.
  const loader = useRef(load);
  useEffect(() => {
    loader.current = load;
  });
  useEffect(() => {
    if (key === null) return;
    let live = true;
    loader.current().then(
      (data) => live && setValue({ key, data }),
      () => live && setValue({ key, data: null }),
    );
    return () => {
      live = false;
    };
  }, [key]);
  return value && value.key === key ? value.data : undefined;
}

const usage = (sessionId: string | null) => transport.request({ type: 'GetUsage', session_id: sessionId }).then((r) => r.report);
const limits = () => transport.request({ type: 'GetLimits' }).then((r) => r.limits);
const summary = () => transport.request({ type: 'GetUsageSummary' }).then((r) => r.summary);

const tokens = (u: UsageTotals) => u.input_tokens + u.output_tokens;

const PURPOSE_ICONS: Record<string, string> = { 'auto judge': 'shield', 'image generation': 'image', compaction: 'layers', 'done gate': 'check', 'relay summary': 'repeat' };

/** Cost as counted, with the requests whose cost no one reported named apart. */
function Cost({ u }: { u: UsageTotals }) {
  return (
    <>
      <b>{u.requests && u.cost_usd === 0 && u.unknown_cost_requests === u.requests ? t('spend.na') : fmtCost(u.cost_usd)}</b>
      <span>{u.unknown_cost_requests ? t('spend.unknownCost', { count: u.unknown_cost_requests }) : t('spend.cost')}</span>
    </>
  );
}

/** Providers send a reset as a duration ("6m0s"), a Unix time or a date (Anthropic); a time is written out. */
function resetText(reset: string): string {
  if (/^\d{4}-\d\d-\d\dT/.test(reset)) return fmtWhen(Date.parse(reset));
  if (!/^\d{10,}$/.test(reset)) return reset;
  const at = Number(reset);
  return fmtWhen(at < 1e12 ? at * 1000 : at);
}

/** What a provider reports about its balance and rate limits, or that it reports nothing. */
function ProviderLimitRows({ p }: { p: ProviderLimits | undefined }) {
  if (!p || (p.balance_usd === null && p.balance_diem === null && p.requests_limit === null && p.tokens_limit === null)) return <p className="xs t3 spend-empty">{t('spend.noLimits')}</p>;
  const window = (used: bigint | null, limit: bigint | null, reset: string | null, label: string) =>
    limit === null || used === null ? null : (
      <div className="limit-w" key={label}>
        <div className="row xs t2">
          <span>{label}</span>
          <span className="grow" />
          <span className="num">{t('limits.left', { left: fmtNumber(Number(used)), limit: fmtNumber(Number(limit)) })}</span>
        </div>
        <div className={Number(used) / Number(limit) < 0.2 ? 'bar-p bad' : 'bar-p'} role="progressbar" aria-valuenow={Number(used)} aria-valuemin={0} aria-valuemax={Number(limit)}>
          <i style={{ width: `${Math.min(100, (Number(used) / Number(limit)) * 100)}%` }} />
        </div>
        {reset && <div className="xs t3">{t('limits.resetsAt', { when: resetText(reset) })}</div>}
      </div>
    );
  return (
    <div className="limit">
      {(p.balance_usd !== null || p.balance_diem !== null) && (
        <div className="row xs"><span className="t2">{t('spend.balanceRow')}</span><span className="grow" /><b className="num">{p.balance_usd !== null ? fmtCost(p.balance_usd) : t('spend.diem', { value: fmtNumber(p.balance_diem ?? 0) })}</b></div>
      )}
      {window(p.requests_remaining, p.requests_limit, p.requests_reset, t('limits.requests'))}
      {window(p.tokens_remaining, p.tokens_limit, p.tokens_reset, t('limits.tokens'))}
      <div className="xs t3">{t('limits.updated', { when: fmtWhen(p.updated_at) })}</div>
    </div>
  );
}

/** The same subscription readings as the limits panel, for this session's engine. */
function AgentLimitRows() {
  const engine = useActive((s) => s.summary.engine);
  const panel = useCore<LimitsPanel>(engine?.agent_id ?? null, () => transport.request({ type: 'GetLimitsPanel' }).then((r) => r.panel));
  // A session on a provider's API spends no subscription: there is nothing to wait for.
  if (engine && engine.kind !== 'agent') return <p className="xs t3 spend-empty">{t('limits.byApi')}</p>;
  if (panel === undefined) return <div className="skel w55" />;
  const agents = panel?.engines.filter((e) => e.engine === `agent:${engine?.agent_id}`) ?? [];
  if (!agents.length) return <p className="xs t3 spend-empty">{t('limits.noHarness')}</p>;
  return <>{agents.map((a) => (
    <div key={a.engine} className="limit">
      <div className="row xs"><span className="med">{a.label}</span></div>
      {a.windows.map((w) => <Window key={w.name} w={w} />)}
      {!a.windows.length && <p className="xs t3">{a.note ?? t('limits.notReported')}</p>}
    </div>
  ))}</>;
}

/** Balance and limits of one provider, and what was spent on it so far. */
export function ProviderSpend({ source }: { source: string }) {
  const all = useCore<UsageReport>('all', () => usage(null));
  const lim = useCore<Limits>('limits', limits);
  if (all === undefined || lim === undefined) return <div className="skel w55" />;
  const spent = all?.by_engine.find((g) => g.key === `provider:${source}`)?.totals;
  return (
    <div className="stack">
      <div className="stats three">
        <div className="stat k-sky"><b>{spent ? fmtTokens(tokens(spent)) : t('spend.na')}</b><span>{t('spend.tokensAll')}</span></div>
        <div className="stat k-plum">{spent ? <Cost u={spent} /> : <><b>{t('spend.na')}</b><span>{t('spend.cost')}</span></>}</div>
        <div className="stat k-ok"><b>{spent ? fmtNumber(spent.requests) : t('spend.na')}</b><span>{t('spend.requests')}</span></div>
      </div>
      <ProviderLimitRows p={lim?.providers.find((p) => p.provider_id === source)} />
    </div>
  );
}

/** The compact spend of the session in its header, with the full summary on click. */
const RING = 2 * Math.PI * 6;

/** How full the context is: a ring with the share, or the tokens when the window is unknown. */
export type ContextFill = { tokens: number; limit: number | null };

/** Spend and context in one chip: the cost and how full the context is. The popover has
 *  both in full, with the tokens in and out. */
export function SpendChip({ context }: { context: ContextFill }) {
  const items = useActive((s) => s.items) ?? [];
  const s = sessionSpend(items);
  const sessionId = useApp((st) => st.activeId);
  // The same total as in the popover. The feed alone does not know turns that are not
  // loaded, nor the sessions this one started.
  const [spent, setSpent] = useState<{ id: string; totals: UsageTotals } | null>(null);
  useEffect(() => {
    if (!sessionId) return;
    let live = true;
    usage(sessionId).then((r) => live && setSpent({ id: sessionId, totals: r.total }), () => {});
    return () => {
      live = false;
    };
  }, [sessionId, s.turns]);
  const total = spent?.id === sessionId ? spent.totals : null;
  const cost = total && total.requests > total.unknown_cost_requests ? total.cost_usd : s.cost;
  const used = context.limit ? context.tokens / context.limit : 0;
  const ctxTip = context.limit
    ? t('session.context', { used: fmtTokens(context.tokens), limit: fmtTokens(context.limit) })
    : t('session.contextNoLimit', { used: fmtTokens(context.tokens) });
  return (
    <Menu
      wide
      trigger={(p) => (
        <button type="button" className="chip num spend-chip" aria-label={`${t('spend.open')}. ${ctxTip}`} data-tip={ctxTip} {...p}>
          <Icon name="wallet" />
          <b>{cost === null ? t('spend.na') : fmtCost(cost)}</b>
          <span className="spend-sep" aria-hidden="true" />
          {context.limit ? (
            <svg className="ring" viewBox="0 0 16 16" aria-hidden="true">
              <circle className="tr" cx="8" cy="8" r="6" />
              <circle className={used > 0.8 ? 'vl hot' : 'vl'} cx="8" cy="8" r="6" strokeDasharray={RING} strokeDashoffset={RING * (1 - Math.min(1, used))} />
            </svg>
          ) : <Icon name="layers" />}
          <span className="ctx-share">{context.limit ? `${Math.round(Math.min(1, used) * 100)}%` : fmtTokens(context.tokens)}</span>
        </button>
      )}
    >
      {() => <SpendSummary context={ctxTip} />}
    </Menu>
  );
}

function SpendSummary({ context }: { context: string }) {
  const sessionId = useApp((s) => s.activeId);
  const providerId = useActive((s) => s.summary.provider_id);
  const provider = useApp((s) => s.providers.find((p) => p.id === providerId));
  const agent = useActive((s) => s.summary.engine?.kind === 'agent');
  const report = useCore<UsageReport>(sessionId, () => usage(sessionId));
  const sum = useCore<UsageSummary>('summary', summary);
  const lim = useCore<Limits>('limits', limits);
  const sched = report?.by_schedule ?? [];
  const schedTotal = sched.reduce((a, g) => ({ tokens: a.tokens + tokens(g.totals), cost: a.cost + g.totals.cost_usd }), { tokens: 0, cost: 0 });
  return (
    <div className="spend-pop">
      <div className="spend-row spend-ctx"><Icon name="layers" size="sm" /><span>{context}</span></div>
      <div className="mh caps">{report && report.by_session.length > 1 ? t('spend.sessionFamily', { count: report.by_session.length - 1 }) : t('spend.session')}</div>
      {report === undefined ? (
        <div className="skel w55" />
      ) : report === null ? (
        <p className="xs t3 spend-empty">{t('spend.noSource')}</p>
      ) : (
        <div className="stats three">
          <div className="stat k-sky"><b>{fmtTokens(report.total.input_tokens)}</b><span>{t('spend.tokensIn')}</span></div>
          <div className="stat k-sea"><b>{fmtTokens(report.total.output_tokens)}</b><span>{t('spend.tokensOut')}</span></div>
          <div className="stat k-plum"><Cost u={report.total} /></div>
        </div>
      )}
      {report && report.total.cached_tokens > 0 && (
        <div className="spend-row">
          <Icon name="repeat" size="sm" />
          <span className="grow">{t('spend.cached')}</span>
          <span className="num t2">{fmtTokens(report.total.cached_tokens)}</span>
        </div>
      )}
      {report && serviceShare(report).requests > 0 && (
        <div className="spend-row">
          <Icon name="gear" size="sm" />
          <span className="grow">{t('usage.serviceShare', { percent: serviceShare(report).percent })}</span>
          <span className="num t2">{fmtTokens(serviceShare(report).tokens)}</span>
          <b className="num">{fmtCost(serviceShare(report).cost)}</b>
        </div>
      )}
      {report?.by_purpose.filter((g) => g.key !== 'chat').map((g) => (
        <div key={g.key} className="spend-row">
          <Icon name={PURPOSE_ICONS[g.key] ?? 'gear'} size="sm" />
          <span className="grow">{purposeLabel(g.key)}</span>
          <span className="num t2">{fmtTokens(tokens(g.totals))}</span>
          <b className="num">{fmtCost(g.totals.cost_usd)}</b>
        </div>
      ))}
      {report && (
        <div className="spend-row">
          <Icon name="clock" size="sm" />
          <span className="grow">{t('sched.spend')}</span>
          {sched.length ? (
            <>
              <span className="num t2">{fmtTokens(schedTotal.tokens)}</span>
              <b className="num">{fmtCost(schedTotal.cost)}</b>
            </>
          ) : (
            <span className="t3">{t('sched.spendNone')}</span>
          )}
        </div>
      )}
      {agent && report && report.total.cost_usd > 0 && <p className="xs t3 spend-empty">{t('spend.planNote')}</p>}
      <div className="mh caps">{t('spend.allEngines')}</div>
      {sum === undefined ? (
        <div className="skel w55" />
      ) : sum === null ? (
        <p className="xs t3 spend-empty">{t('spend.noSource')}</p>
      ) : (
        <div className="stats three">
          <div className="stat k-sky"><b>{fmtCost(sum.today.cost_usd)}</b><span>{t('spend.today')}</span></div>
          <div className="stat k-plum"><b>{fmtCost(sum.month.cost_usd)}</b><span>{t('spend.month')}</span></div>
          <div className="stat k-ok"><b>{fmtTokens(tokens(sum.month))}</b><span>{t('spend.tokensMonth')}</span></div>
        </div>
      )}
      <div className="mh caps">{provider ? t('spend.provider', { name: provider.name }) : t('spend.providerNone')}</div>
      {lim === undefined ? <div className="skel w55" /> : provider ? <ProviderLimitRows p={lim?.providers.find((p) => p.provider_id === provider.id)} /> : <p className="xs t3 spend-empty">{t('spend.noSource')}</p>}
      <div className="mh caps">{t('limits.title')}</div>
      {lim === undefined ? <div className="skel w55" /> : <AgentLimitRows />}
    </div>
  );
}

/** The purposes the core counts: chat, the services around it and image generation. */
function purposeLabel(key: string): string {
  if (key === 'chat') return t('usage.purpose.chat');
  if (key === 'auto judge') return t('usage.purpose.judge');
  if (key === 'image generation') return t('usage.purpose.image');
  if (key === 'compaction') return t('usage.purpose.compaction');
  if (key === 'done gate') return t('usage.purpose.gate');
  if (key === 'relay summary') return t('usage.purpose.relay');
  return key;
}

/** Groups as rows: name, tokens and cost, with a bar against the largest. */
function GroupRows({ groups, label }: { groups: UsageGroup[]; label: (g: UsageGroup) => string }) {
  const by = (g: UsageGroup) => g.totals.cost_usd || tokens(g.totals);
  const max = Math.max(1e-9, ...groups.map(by));
  return (
    <div className="glist nest">
      {groups.map((g) => (
        <div key={g.key} className="gi usage-row">
          <span className="gi-t">
            <span className="row gap-2"><span className="trunc grow">{label(g)}</span><span className="num xs t3">{t('usage.rowNote', { requests: fmtNumber(g.totals.requests), tokens: fmtTokens(tokens(g.totals)) })}</span><b className="num usage-cost">{g.totals.requests > 0 && g.totals.unknown_cost_requests === g.totals.requests && !g.totals.cost_usd ? t('spend.na') : fmtCost(g.totals.cost_usd)}</b></span>
            <span className="bar-p usage-bar"><i style={{ width: `${(by(g) / max) * 100}%` }} /></span>
          </span>
        </div>
      ))}
    </div>
  );
}

/** Settings, Usage: today and this month, then every day, engine, model and schedule. */
export function UsageHistory() {
  const report = useCore<UsageReport>('all', () => usage(null));
  const sum = useCore<UsageSummary>('summary', summary);
  if (report === undefined || sum === undefined) return <div className="skel w55" />;
  if (report === null || sum === null) return <p className="xs t3">{t('spend.noSource')}</p>;
  const day = (key: string) => fmtDay(new Date(`${key}T00:00:00`).getTime());
  return (
    <div className="stack">
      <div className="stats">
        <div className="stat k-sky"><b>{fmtCost(sum.today.cost_usd)}</b><span>{t('spend.today')}</span></div>
        <div className="stat k-plum"><b>{fmtCost(sum.month.cost_usd)}</b><span>{t('spend.month')}</span></div>
        <div className="stat k-ok"><b>{fmtTokens(tokens(sum.month))}</b><span>{t('spend.tokensMonth')}</span></div>
        <div className="stat k-acc"><b>{fmtNumber(sum.month.requests)}</b><span>{t('spend.requests')}</span></div>
      </div>
      <div className="caps glist-h">{t('usage.byDay')}</div>
      {report.by_day.length ? <GroupRows groups={report.by_day} label={(g) => day(g.key)} /> : <p className="xs t3 glist-note">{t('usage.none')}</p>}
      {report.by_engine.length > 0 && <><div className="caps glist-h">{t('usage.byEngine')}</div><GroupRows groups={report.by_engine} label={(g) => g.label ?? g.key} /></>}
      {report.by_model.length > 0 && <><div className="caps glist-h">{t('usage.byModel')}</div><GroupRows groups={report.by_model} label={(g) => g.label ?? g.key} /></>}
      {report.by_purpose.length > 0 && <><div className="caps glist-h">{t('usage.byPurpose')}</div><GroupRows groups={report.by_purpose} label={(g) => purposeLabel(g.key)} /><p className="xs t3 glist-note">{t('usage.serviceNote', { percent: serviceShare(report).percent, cost: fmtCost(serviceShare(report).cost) })}</p></>}
      {report.by_schedule.length > 0 && <><div className="caps glist-h">{t('sched.spend')}</div><GroupRows groups={report.by_schedule} label={(g) => g.label ?? g.key} /></>}
    </div>
  );
}
