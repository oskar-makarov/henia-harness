// The agent knows its budget: what the session's engines have left and the line the agent
// reads, and the rules near a limit, for one session or for all.
import { useEffect, useState } from 'react';
import type { BudgetNotice } from '@protocol/BudgetNotice';
import type { BudgetPolicy } from '@protocol/BudgetPolicy';
import type { BudgetReport } from '@protocol/BudgetReport';
import type { NearLimitAction } from '@protocol/NearLimitAction';
import { transport } from '../transport';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx, fmtCost, fmtPercent, fmtTokens, fmtWhen } from '../lib/format';
import { Choice, Toggle } from './rows';
import { Icon, Modal } from './ui';
import { Window } from './Money';

const fail = (e: unknown) => useApp.getState().fail(e);

/** `out_until` of an engine that is out with nothing saying when it comes back. */
const NO_RESET = 9_999_999_999_999;

const ACTIONS: NearLimitAction[] = ['notify', 'pause', 'cheap', 'next_engine'];
const NEAR = [50, 60, 70, 80, 90, 95];

/** A number field in a settings row: empty is "none". */
function Amount({ icon, cat, label, note, value, step, onChange }: { icon: string; cat: string; label: string; note: string; value: number | null; step: number; onChange: (v: number | null) => void }) {
  // Drawn anew (by its key) when the saved value changes.
  const [text, setText] = useState(value == null ? '' : String(value));
  const commit = () => {
    const n = Number(text.replace(',', '.'));
    const next = text.trim() && Number.isFinite(n) && n > 0 ? n : null;
    if (next !== value) onChange(next);
    else setText(value == null ? '' : String(value));
  };
  return (
    <div className="gi">
      <span className={cx('tool-ic', cat)}><Icon name={icon} /></span>
      <span className="gi-t"><span className="trunc">{label}</span><small>{note}</small></span>
      <input
        className="input num bud-amount"
        type="number"
        min={0}
        step={step}
        inputMode="decimal"
        aria-label={label}
        placeholder={t('budget.none')}
        value={text}
        onChange={(e) => setText(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => e.key === 'Enter' && (e.currentTarget as HTMLInputElement).blur()}
      />
    </div>
  );
}

/** The rules: budget in money or tokens, where "near" starts and what happens there. */
export function BudgetRules({ sessionId }: { sessionId?: string }) {
  const [policy, setPolicy] = useState<BudgetPolicy | null>(null);
  const [own, setOwn] = useState(false);
  useEffect(() => {
    transport.request({ type: 'GetBudgetPolicy', session_id: sessionId ?? null }).then((r) => { setPolicy(r.policy); setOwn(r.own); }, () => undefined);
  }, [sessionId]);
  if (!policy) return null;
  const save = (next: BudgetPolicy | null) => {
    transport.request({ type: 'SetBudgetPolicy', session_id: sessionId ?? null, policy: next }).then((r) => { setPolicy(r.policy); setOwn(r.own); }, fail);
  };
  const editable = !sessionId || own;
  const set = (change: Partial<BudgetPolicy>) => save({ ...policy, ...change });
  return (
    <div className="glist nest bud-rules">
      {sessionId && <Toggle icon="sliders" cat="k-sea" label={t('budget.own')} note={t('budget.ownNote')} on={own} onChange={(on) => save(on ? policy : null)} />}
      <fieldset className="bud-set" disabled={!editable}>
        <Amount key={`usd-${policy.max_usd ?? ''}`} icon="wallet" cat="k-clay" label={t('budget.maxUsd')} note={t('budget.maxUsdNote')} value={policy.max_usd ?? null} step={0.5} onChange={(max_usd) => set({ max_usd })} />
        <Amount key={`tok-${policy.max_tokens ?? ''}`} icon="chart" cat="k-sky" label={t('budget.maxTokens')} note={t('budget.maxTokensNote')} value={policy.max_tokens ?? null} step={10000} onChange={(v) => set({ max_tokens: v == null ? null : Math.round(v) })} />
        <Choice icon="hourglass" cat="k-plum" label={t('budget.near')} note={t('budget.nearNote')} value={String(policy.near_percent)} options={NEAR.map((n) => ({ id: String(n), label: fmtPercent(n) }))} onChange={(v) => set({ near_percent: Number(v) })} />
        <Choice icon="node" cat="k-acc" label={t('budget.action')} note={t(`budget.actionNote.${policy.near_limit}` as Key)} value={policy.near_limit} options={ACTIONS.map((a) => ({ id: a, label: t(`budget.action.${a}` as Key) }))} onChange={(near_limit) => set({ near_limit })} />
      </fieldset>
    </div>
  );
}

function outText(until: number): string {
  return until >= NO_RESET ? t('budget.outBalance') : t('budget.outUntil', { when: fmtWhen(until) });
}

/** What the session's engines have left, the agent's line and the session's rules. */
function BudgetDialog({ sessionId, onClose }: { sessionId: string; onClose: () => void }) {
  const [report, setReport] = useState<BudgetReport | null>(null);
  useEffect(() => {
    let live = true;
    const load = () => transport.request({ type: 'GetBudget', session_id: sessionId }).then((r) => live && setReport(r.report), fail);
    void load();
    const off = transport.subscribe((id, e) => {
      if (id === sessionId && (e.type === 'TurnFinished' || e.type === 'BudgetNotice')) void load();
    });
    return () => {
      live = false;
      off();
    };
  }, [sessionId]);
  return (
    <Modal title={t('budget.title')} onClose={onClose} footer={<button type="button" className="btn btn-secondary btn-sm" onClick={onClose}>{t('common.close')}</button>}>
      <div className="stack bud">
        <p className="xs t3">{t('budget.note')}</p>
        {report === null ? (
          <div className="skel w55" />
        ) : (
          <>
            <div className="caps glist-h">{t('budget.line')}</div>
            {report.line ? <p className="bud-line sunk mono xs">{report.line}</p> : <p className="xs t3">{t('budget.noLine')}</p>}
            <div className="bud-spent">
              <div className="cmp-stat">
                <Icon name="wallet" size="sm" />
                <span className="grow">
                  <span className="t3">{t('budget.spent')}</span>
                  <b className="num">{fmtCost(report.spent_usd)}{report.spent_unknown && <span className="t3 xs"> {t('budget.spentUnknown')}</span>}</b>
                </span>
              </div>
              <div className="cmp-stat">
                <Icon name="chart" size="sm" />
                <span className="grow"><span className="t3">{t('budget.tokensLabel')}</span><b className="num">{fmtTokens(report.tokens)}</b></span>
              </div>
            </div>
            <div className="caps glist-h">{t('budget.engines')}</div>
            <div className="lim-list">
              {report.engines.map((e) => (
                <section key={e.engine} className="lim-e" aria-label={e.label}>
                  <div className="row gap-1">
                    <b className="trunc grow">{e.label}</b>
                    <span className={cx('badge', e.current && 'ok')}>{t(e.current ? 'budget.current' : 'budget.fallback')}</span>
                  </div>
                  {e.out_until != null && <p className="xs del">{outText(e.out_until)}</p>}
                  {e.windows.length === 0 ? <p className="xs t3">{t('budget.noWindows')}</p> : e.windows.map((w) => <Window key={w.name + w.unit} w={w} />)}
                  {e.month_usd > 0 && <p className="xs t3">{t('budget.month', { cost: fmtCost(e.month_usd) })}{e.month_unknown && ` ${t('budget.spentUnknown')}`}</p>}
                </section>
              ))}
            </div>
            <div className="caps glist-h">{t('budget.rules')}</div>
            <BudgetRules sessionId={sessionId} />
          </>
        )}
      </div>
    </Modal>
  );
}

let openBudget: ((id: string) => void) | null = null;

/** Opens the budget of a session, from the session menu. */
export const showBudget = (id: string) => openBudget?.(id);

export function BudgetOverlay() {
  const [id, setId] = useState<string | null>(null);
  useEffect(() => {
    openBudget = setId;
    return () => {
      openBudget = null;
    };
  }, []);
  return id ? <BudgetDialog sessionId={id} onClose={() => setId(null)} /> : null;
}

/** The quiet feed line of a budget notice. */
export function budgetNoticeText(n: BudgetNotice): string {
  const budget = [n.budget_usd != null ? fmtCost(n.budget_usd) : null, n.budget_tokens != null ? t('budget.tokens', { tokens: fmtTokens(n.budget_tokens) }) : null].filter(Boolean).join(', ');
  const base =
    n.kind === 'limit_near'
      ? t('budget.notice.limit', { engine: n.engine_label ?? '', percent: fmtPercent(n.percent) }) + (n.resets_at != null ? `, ${t('budget.notice.resets', { when: fmtWhen(n.resets_at) })}` : '')
      : n.kind === 'budget_near'
        ? t('budget.notice.budgetNear', { percent: fmtPercent(n.percent), budget })
        : t('budget.notice.budgetReached', { budget });
  return n.action === 'notify' || n.kind === 'budget_reached' ? base : `${base}: ${t(`budget.notice.do.${n.action}` as Key)}`;
}
