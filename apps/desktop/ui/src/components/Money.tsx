// Engines, limits and money in the window: the limits and costs panel, comparing models
// and research. Each is an overlay that opens from the palette, a slash command, the
// session menu or Settings; none of them sits on the main screen.
import { useEffect, useState } from 'react';
import type { CompareGroup } from '@protocol/CompareGroup';
import type { CostEstimate } from '@protocol/CostEstimate';
import type { EngineLimits } from '@protocol/EngineLimits';
import type { LimitWindow } from '@protocol/LimitWindow';
import type { LimitsPanel } from '@protocol/LimitsPanel';
import type { RunTarget } from '@protocol/RunTarget';
import type { SubagentLane } from '@protocol/SubagentLane';
import { useActive, useApp } from '../state/store';
import { transport } from '../transport';
import { fmtAgo, t } from '../i18n';
import { cx, fmtCost, fmtNumber, fmtPercent, fmtSpan, fmtTokens, fmtWhen } from '../lib/format';
import { allChoices, estimateText, targetKey, useEngines, type Choice } from '../lib/engines';
import { localControlsAvailable } from '../lib/availability';
import { Markdown } from './Markdown';
import { Icon, IconButton, Modal } from './ui';

// ---------- Limits and costs ----------

function windowName(w: LimitWindow): string {
  const m = /^(\d+)([hd])(?::(.+))?$/.exec(w.name);
  // `7d:Opus`: the week of one model family, as Claude Code reports it.
  if (m && m[3]) return t('limits.w.daysModel', { count: m[1], model: m[3] });
  if (m) return t(m[2] === 'h' ? 'limits.w.hours' : 'limits.w.days', { count: m[1] });
  if (w.name === 'requests' || w.name === 'tokens' || w.name === 'balance') return t(`limits.w.${w.name}`);
  return t('limits.w.plan');
}

function amount(value: number, unit: string): string {
  if (unit === 'usd') return fmtCost(value);
  if (unit === 'tokens') return fmtTokens(value);
  if (unit === 'diem') return `${fmtNumber(Math.round(value * 100) / 100)} DIEM`;
  return fmtNumber(value);
}

export function Window({ w }: { w: LimitWindow }) {
  const used = w.used_percent ?? null;
  const left =
    w.remaining == null ? null : w.limit != null ? t('limits.ofLimit', { amount: amount(w.remaining, w.unit), limit: amount(w.limit, w.unit) }) : t('limits.amountLeft', { amount: amount(w.remaining, w.unit) });
  return (
    <div className="lim-w">
      <div className="row gap-1">
        <span className="t2 grow trunc">{windowName(w)}</span>
        <b className="xs">{used != null ? t('limits.used', { percent: fmtPercent(used) }) : left}</b>
      </div>
      {used != null && <span className={cx('bar-p usage-bar', used >= 90 && 'bad')}><i style={{ width: `${Math.min(100, used)}%` }} /></span>}
      <div className="row gap-2 xs t3 wrap">
        {used != null && left && <span>{left}</span>}
        {w.resets_at != null && <span>{t('limits.resets', { when: fmtWhen(w.resets_at) })}</span>}
      </div>
      {w.runs_out_at != null && (
        <p className="lim-fc xs"><Icon name="hourglass" size="xs" />{t('limits.runsOut', { when: fmtWhen(w.runs_out_at) })}</p>
      )}
    </div>
  );
}

function Spending({ e }: { e: EngineLimits }) {
  // A CLI agent's subscription has no price per request: no made-up zero dollars.
  const agent = e.engine.startsWith('agent:');
  const money = (totals: EngineLimits['today']) =>
    totals.cost_usd > 0 ? fmtCost(totals.cost_usd) : agent ? t('limits.subscription') : totals.unknown_cost_requests > 0 ? t('spend.na') : fmtCost(0);
  const cell = (label: string, totals: EngineLimits['today']) => (
    <div className="lim-cell"><span className="xs t3 trunc">{label}</span><b className="xs">{money(totals)}</b></div>
  );
  return <div className="lim-spend">{cell(t('limits.today'), e.today)}{cell(t('limits.week'), e.week)}{cell(t('limits.month'), e.month)}</div>;
}

function Engine({ e }: { e: EngineLimits }) {
  return (
    <section className="lim-e nest" aria-label={e.label}>
      <header className="lim-h">
        <span className="row gap-1"><Icon name={e.engine.startsWith('agent:') ? 'term' : 'cpu'} size="sm" /><b className="trunc">{e.label}</b></span>
        {e.source && e.read_at != null && <small className="xs t3 trunc">{t('limits.source', { source: e.source, when: fmtWhen(e.read_at) })}</small>}
      </header>
      {e.windows.map((w, i) => <Window key={`${w.name}-${i}`} w={w} />)}
      {e.note && <p className="xs t3">{e.note}</p>}
      <Spending e={e} />
    </section>
  );
}

function laneLabel(lane: SubagentLane): string {
  const [engine, level] = lane.key.split('#');
  const name = engine === 'cli' ? t('limits.queueCli') : engine.replace(/^provider:/, '');
  return level && level !== '1' ? `${name}, ${t('limits.queueLevel', { level })}` : name;
}

function Queue({ lanes }: { lanes: SubagentLane[] }) {
  return (
    <>
      <div className="caps glist-h">{t('limits.queue')}</div>
      <p className="xs t3">{t('limits.queueNote')}</p>
      {lanes.length === 0 ? (
        <p className="xs t3">{t('limits.queueEmpty')}</p>
      ) : (
        <div className="glist nest">
          {lanes.map((l) => (
            <div key={l.key} className="gi">
              <span className="tool-ic k-sea"><Icon name="node" /></span>
              <span className="gi-t">
                <span className="trunc">{laneLabel(l)}</span>
                <small>
                  {t('limits.queueRow', { running: String(l.running), allowed: String(l.allowed), waiting: String(l.waiting.length) })}
                  {l.allowed < l.max ? `. ${t('limits.throttled')}` : ''}
                </small>
                {l.waiting.length > 0 && <small className="trunc">{l.waiting.join(', ')}</small>}
              </span>
            </div>
          ))}
        </div>
      )}
    </>
  );
}

/** The panel's content: also the body of the settings page. */
export function LimitsBody({ sessionId }: { sessionId?: string | null }) {
  const [panel, setPanel] = useState<LimitsPanel | null | undefined>(undefined);
  const [lanes, setLanes] = useState<SubagentLane[]>([]);
  const [estimate, setEstimate] = useState<CostEstimate | null>(null);
  const agent = useActive((s) => s.summary.engine.kind === 'agent') ?? false;
  useEffect(() => {
    transport.request({ type: 'GetLimitsPanel' }).then((r) => setPanel(r.panel), () => setPanel(null));
    if (localControlsAvailable()) transport.request({ type: 'GetSubagentQueue' }).then((r) => setLanes(r.lanes), () => undefined);
    if (sessionId && localControlsAvailable()) transport.request({ type: 'EstimateCost', session_id: sessionId, text: '' }).then((r) => setEstimate(r.estimate), () => undefined);
  }, [sessionId]);
  if (panel === undefined) return <p className="row gap-1 t3"><span className="spin" /></p>;
  if (panel === null) return <p className="xs t3">{t('limits.none')}</p>;
  return (
    <div className="lim">
      {estimate && (
        <div className="cmp-stat lim-est"><Icon name="chart" size="sm" /><span className="grow t2">{estimateText(estimate.usd, estimate.input_tokens, estimate.output_tokens, estimate.cached_tokens, agent)}</span></div>
      )}
      <div className="lim-saved">
        <div className="cmp-stat ok"><Icon name="layers" size="sm" /><span className="grow"><span className="t3">{t('limits.cacheSaved')}</span><b>{fmtCost(panel.cache_saved_month_usd)}</b></span></div>
        {panel.routed_saved_month_usd > 0 && (
          <div className="cmp-stat ok"><Icon name="cpu" size="sm" /><span className="grow"><span className="t3">{t('limits.routedSaved')}</span><b>{fmtCost(panel.routed_saved_month_usd)}</b></span></div>
        )}
      </div>
      {panel.engines.length === 0 ? <p className="xs t3">{t('limits.none')}</p> : <div className="lim-list">{panel.engines.map((e) => <Engine key={e.engine} e={e} />)}</div>}
      {localControlsAvailable() && <Queue lanes={lanes} />}
    </div>
  );
}

function LimitsOverlay({ onClose }: { onClose: () => void }) {
  const sessionId = useApp((s) => (s.view === 'session' ? s.activeId : null));
  return (
    <Modal title={t('limits.panelTitle')} onClose={onClose}>
      <p className="xs t3">{t('limits.note')}</p>
      <LimitsBody sessionId={sessionId} />
    </Modal>
  );
}

// ---------- Engine picker ----------

/** Choices to tick, loaded once. */
function useChoices(): Choice[] | null {
  const [choices, setChoices] = useState<Choice[] | null>(null);
  useEffect(() => {
    void allChoices().then(setChoices, () => setChoices([]));
  }, []);
  return choices;
}

function Picker({ choices, picked, onToggle, max }: { choices: Choice[]; picked: RunTarget[]; onToggle: (target: RunTarget) => void; max: number }) {
  const keys = picked.map(targetKey);
  return (
    <div className="glist nest cmp-pick">
      {choices.map((c) => {
        const on = keys.includes(targetKey(c.target));
        return (
          <label key={targetKey(c.target)} className="gi clk">
            <input type="checkbox" checked={on} disabled={!on && picked.length >= max} onChange={() => onToggle(c.target)} />
            <span className="gi-t"><span className="trunc">{c.label}</span></span>
          </label>
        );
      })}
    </div>
  );
}

// ---------- Compare ----------

function CompareColumns({ group }: { group: CompareGroup }) {
  const [busy, setBusy] = useState(false);
  const { fail, open } = useApp.getState();
  const openSession = (session_id: string) => {
    useEngines.getState().open(null);
    void open(session_id);
  };
  const pick = async (session_id: string) => {
    setBusy(true);
    try {
      const r = await transport.request({ type: 'PickCompare', group_id: group.id, session_id });
      useEngines.getState().setGroup(r.group);
      useEngines.getState().open(null);
      void open(session_id);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <>
      <div className="cmp-task"><p className="t2">{group.prompt}</p></div>
      <div className="cmp" style={{ ['--n' as string]: group.entries.length }}>
        {group.entries.map((e) => {
          const done = !!e.answer || !!e.error;
          return (
            <section key={e.session_id} className={cx('cmp-col', group.picked === e.session_id && 'on')} aria-label={e.label}>
              <header className="cmp-h mid">
                <Icon name="cpu" size="sm" /><b className="grow trunc">{e.label}</b>
                <IconButton small label={t('compare.openSession')} icon="ext" onClick={() => openSession(e.session_id)} />
              </header>
              <div className="cmp-stats">
                <div className="cmp-stat"><span className="grow"><span className="t3">{t('attempts.cost')}</span><b>{e.cost_usd == null ? '-' : fmtCost(e.cost_usd)}</b></span></div>
                <div className="cmp-stat"><span className="grow"><span className="t3">{t('compare.time')}</span><b>{e.duration_ms == null ? '-' : fmtSpan(e.duration_ms)}</b></span></div>
              </div>
              <div className="cmp-ans scroll">
                {e.error ? <p className="xs bad">{e.error}</p> : done ? <Markdown text={e.answer} /> : <p className="row gap-1 t3 xs"><span className="spin" />{t('compare.answering')}</p>}
              </div>
              {group.picked === e.session_id ? (
                <span className="chip ok"><Icon name="check" size="sm" />{t('compare.picked')}</span>
              ) : (
                <button type="button" className="btn btn-secondary btn-sm" disabled={busy || !done || !!group.picked} onClick={() => void pick(e.session_id)}>
                  {t('compare.pick')}
                </button>
              )}
            </section>
          );
        })}
      </div>
    </>
  );
}

/** Earlier comparisons in this project, newest first; one opens side by side again. */
function CompareHistory({ groups, onOpen }: { groups: CompareGroup[] | null; onOpen: (group: CompareGroup) => void }) {
  if (groups === null) return <p className="row gap-1 t3 xs"><span className="spin" />{t('compare.historyLoading')}</p>;
  if (!groups.length) return <p className="xs t3 cmp-hist-empty">{t('compare.historyEmpty')}</p>;
  return (
    <div className="rp-files cmp-hist">
      {groups.map((g) => {
        const winner = g.entries.find((e) => e.session_id === g.picked);
        return (
          <button key={g.id} type="button" className="srow cmp-hist-row" onClick={() => onOpen(g)}>
            <span className="tool-ic k-sea"><Icon name="compare" /></span>
            <span className="srow-m">
              <span className="trunc med">{g.prompt}</span>
              <small className="trunc">{t('compare.historyMeta', { count: g.entries.length, when: fmtAgo(g.created_at) })}</small>
            </span>
            <span className="srow-a">
              {winner ? <span className="badge ok trunc"><Icon name="check" size="sm" />{winner.label}</span> : <span className="badge">{t('compare.notPicked')}</span>}
              <Icon name="right" size="sm" />
            </span>
          </button>
        );
      })}
    </div>
  );
}

function CompareOverlay({ onClose }: { onClose: () => void }) {
  const group = useEngines((s) => s.group);
  const setGroup = useEngines((s) => s.setGroup);
  const project = useApp((s) => s.projectPath);
  const fail = useApp((s) => s.fail);
  const choices = useChoices();
  const [prompt, setPrompt] = useState('');
  const [picked, setPicked] = useState<RunTarget[]>([]);
  const [busy, setBusy] = useState(false);
  const [tab, setTab] = useState<'new' | 'history'>('new');
  const [history, setHistory] = useState<CompareGroup[] | null>(null);
  // Earlier comparisons of this project, read when the overlay opens and on going back.
  useEffect(() => {
    if (group) return;
    let live = true;
    transport.request({ type: 'ListCompares' }).then(
      (r) => live && setHistory(r.groups.filter((g) => g.project_path === project).sort((a, b) => b.created_at - a.created_at)),
      () => live && setHistory([]),
    );
    return () => {
      live = false;
    };
  }, [group, project]);
  // Answers arrive as the engines finish.
  const groupId = group?.id;
  useEffect(() => {
    if (!groupId) return;
    return transport.subscribe((_sessionId, event) => {
      if (event.type === 'CompareUpdated' && event.group.id === groupId) setGroup(event.group);
    });
  }, [groupId, setGroup]);
  const toggle = (target: RunTarget) => {
    const key = targetKey(target);
    setPicked((p) => (p.some((x) => targetKey(x) === key) ? p.filter((x) => targetKey(x) !== key) : [...p, target]));
  };
  const start = async () => {
    if (!project) return;
    setBusy(true);
    try {
      const r = await transport.request({ type: 'StartCompare', project_path: project, prompt: prompt.trim(), targets: picked });
      setGroup(r.group);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  const ok = prompt.trim() && picked.length >= 2 && picked.length <= 4;
  return (
    <Modal
      title={t('compare.title')}
      onClose={onClose}
      footer={
        group ? (
          <>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => { setTab('history'); setGroup(null); }}><Icon name="left" size="sm" />{t('compare.history')}</button>
            <span className="grow" />
          </>
        ) : tab === 'new' ? (
          <>
            <span className="xs t3 grow">{picked.length < 2 ? t('compare.pickCount') : ''}</span>
            <button type="button" className="btn btn-primary btn-sm" disabled={!ok || busy} onClick={() => void start()}>{t('compare.start')}</button>
          </>
        ) : undefined
      }
    >
      {group ? (
        <CompareColumns group={group} />
      ) : (
        <>
        <div className="seg cmp-tabs" role="tablist" aria-label={t('compare.title')}>
          <button type="button" role="tab" aria-selected={tab === 'new'} className={cx(tab === 'new' && 'on')} onClick={() => setTab('new')}>{t('compare.new')}</button>
          <button type="button" role="tab" aria-selected={tab === 'history'} className={cx(tab === 'history' && 'on')} onClick={() => setTab('history')}>
            {t('compare.history')}{history && history.length > 0 && <span className="num t3">{history.length}</span>}
          </button>
        </div>
        {tab === 'history' ? <CompareHistory groups={history} onOpen={setGroup} /> : (
        <div className="form-col">
          <p className="xs t3">{t('compare.note')}</p>
          <label className="field">
            <span className="caps">{t('compare.question')}</span>
            <textarea className="input" rows={3} value={prompt} data-autofocus onChange={(e) => setPrompt(e.target.value)} />
          </label>
          <span className="caps">{t('compare.engines')}</span>
          {choices ? <Picker choices={choices} picked={picked} onToggle={toggle} max={4} /> : <span className="spin" />}
        </div>
        )}
        </>
      )}
    </Modal>
  );
}

// ---------- Research ----------

const SOURCES = [3, 5, 10, 20, 30];
const COSTS = [null, 0.25, 0.5, 1, 2, 5];

function ResearchOverlay({ onClose }: { onClose: () => void }) {
  const project = useApp((s) => s.projectPath);
  const fail = useApp((s) => s.fail);
  const choices = useChoices();
  const [question, setQuestion] = useState('');
  const [sources, setSources] = useState(10);
  const [cost, setCost] = useState<number | null>(1);
  const [target, setTarget] = useState<string>('');
  const [busy, setBusy] = useState(false);
  const henia = (choices ?? []).filter((c) => c.target.kind === 'henia');
  const start = async () => {
    if (!project) return;
    setBusy(true);
    try {
      const chosen = henia.find((c) => targetKey(c.target) === target)?.target ?? null;
      const r = await transport.request({ type: 'StartResearch', project_path: project, question: question.trim(), max_sources: sources, max_cost_usd: cost, target: chosen });
      onClose();
      void useApp.getState().open(r.session.info.id);
    } catch (e) {
      fail(e);
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal
      title={t('research.title')}
      onClose={onClose}
      footer={
        <>
          <span className="xs t3 grow">{t('research.asks')}</span>
          <button type="button" className="btn btn-primary btn-sm" disabled={!question.trim() || busy} onClick={() => void start()}>{t('research.start')}</button>
        </>
      }
    >
      <div className="form-col">
        <p className="xs t3">{t('research.note')}</p>
        <label className="field">
          <span className="caps">{t('research.question')}</span>
          <textarea className="input" rows={3} value={question} onChange={(e) => setQuestion(e.target.value)} />
        </label>
        <div className="row gap-2 wrap">
          <label className="field grow">
            <span className="caps">{t('research.sources')}</span>
            <select className="input" value={sources} onChange={(e) => setSources(Number(e.target.value))}>
              {SOURCES.map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <label className="field grow">
            <span className="caps">{t('research.cost')}</span>
            <select className="input" value={cost ?? ''} onChange={(e) => setCost(e.target.value ? Number(e.target.value) : null)}>
              {COSTS.map((c) => <option key={c ?? 'none'} value={c ?? ''}>{c == null ? t('research.costNone') : fmtCost(c)}</option>)}
            </select>
          </label>
          <label className="field grow">
            <span className="caps">{t('research.engine')}</span>
            <select className="input" value={target} onChange={(e) => setTarget(e.target.value)}>
              <option value="">{t('compaction.sameModel')}</option>
              {henia.map((c) => <option key={targetKey(c.target)} value={targetKey(c.target)}>{c.label}</option>)}
            </select>
          </label>
        </div>
      </div>
    </Modal>
  );
}

/** Whichever overlay is open. */
export function EngineOverlays() {
  const overlay = useEngines((s) => s.overlay);
  const close = () => useEngines.getState().open(null);
  if (overlay === 'limits') return <LimitsOverlay onClose={close} />;
  if (overlay === 'compare') return <CompareOverlay onClose={close} />;
  if (overlay === 'research') return <ResearchOverlay onClose={close} />;
  return null;
}
