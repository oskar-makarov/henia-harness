// The task editor: what to do, when, in which session, and on which engines in order. It
// opens over the window from the task list, the right panel, the palette and the slash
// commands `/loop` and `/schedule`.
import { useEffect, useMemo, useState } from 'react';
import type { EventSource, NewSchedule, ScheduleKind, TaskMode } from '../protocol/types';
import type { RunTarget } from '@protocol/RunTarget';
import { useApp, type TaskEditorState } from '../state/store';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { allChoices, targetKey, type Choice } from '../lib/engines';
import { chainFromText, cronLooksValid, dayName, EVENTS, eventName, fromCron, parseTimes, targetLabel, toCron, WEEK } from '../lib/tasks';
import { Icon, IconButton, Modal } from './ui';
import { PickMenu } from './PickMenu';

type When = 'every' | 'times' | 'loop' | 'once' | 'event';
type Unit = 'minutes' | 'hours';

const pad = (n: number) => String(n).padStart(2, '0');
/** A time for `<input type="datetime-local">`, in local time. */
const localInput = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
};
const dateInput = (ms: number) => localInput(ms).slice(0, 10);

function splitMinutes(minutes: number): { amount: string; unit: Unit } {
  return minutes >= 60 && minutes % 60 === 0 ? { amount: String(minutes / 60), unit: 'hours' } : { amount: String(minutes), unit: 'minutes' };
}

interface Draft {
  name: string;
  prompt: string;
  when: When;
  amount: string;
  unit: Unit;
  days: number[];
  times: string;
  cron: string;
  /** The cron line is edited as text, not as days and times. */
  raw: boolean;
  loopMin: string;
  loopMax: string;
  at: string;
  on: EventSource[];
  branch: string;
  perHour: string;
  mode: TaskMode;
  chain: RunTarget[];
  maxRuns: string;
  ends: string;
  notify: boolean;
}

function draftOf(state: TaskEditorState): Draft {
  const s = state.schedule;
  const kind: ScheduleKind = s?.kind ?? state.kind ?? { type: 'every', minutes: 120 };
  const every = splitMinutes(kind.type === 'every' ? kind.minutes : 120);
  const cron = kind.type === 'cron' ? kind.expr : '0 9 * * 1-5';
  const friendly = fromCron(cron);
  return {
    name: s?.name ?? state.name ?? '',
    prompt: s?.prompt ?? state.prompt ?? '',
    when: kind.type === 'self_paced' ? 'loop' : kind.type === 'cron' ? 'times' : kind.type,
    amount: every.amount,
    unit: every.unit,
    days: friendly?.days ?? [1, 2, 3, 4, 5],
    times: (friendly?.times ?? ['09:00']).join(', '),
    cron,
    raw: !friendly,
    loopMin: String(kind.type === 'self_paced' ? kind.min_minutes : 10),
    loopMax: String(kind.type === 'self_paced' ? kind.max_minutes : 120),
    at: localInput(s && kind.type === 'once' ? s.next_run : Date.now() + 3_600_000),
    on: kind.type === 'event' ? kind.on : ['ci_failed'],
    branch: (kind.type === 'event' && kind.branch) || '',
    perHour: String(kind.type === 'event' ? kind.max_per_hour : 4),
    mode: s?.mode ?? state.mode ?? 'continue',
    chain: s?.chain ?? [],
    maxRuns: s?.max_runs ? String(s.max_runs) : '',
    ends: s?.expires_at ? dateInput(s.expires_at) : '',
    notify: s?.notify ?? true,
  };
}

/** The cron line of the draft, from the days and times or as typed. */
function cronOf(d: Draft): string | null {
  if (d.raw) return cronLooksValid(d.cron) ? d.cron.trim() : null;
  const times = parseTimes(d.times);
  return times ? toCron({ days: d.days, times }) : null;
}

const asksGithub = (d: Draft) => d.on.some((x) => x !== 'webhook');

function kindOf(d: Draft): ScheduleKind | null {
  switch (d.when) {
    case 'every': {
      const minutes = Math.round(Number(d.amount) * (d.unit === 'hours' ? 60 : 1));
      return Number.isFinite(minutes) && minutes >= 1 ? { type: 'every', minutes } : null;
    }
    case 'times': {
      const expr = cronOf(d);
      return expr ? { type: 'cron', expr } : null;
    }
    case 'loop': {
      const min = Math.round(Number(d.loopMin));
      const max = Math.round(Number(d.loopMax));
      return min >= 1 && max >= min ? { type: 'self_paced', min_minutes: min, max_minutes: max } : null;
    }
    case 'once':
      return d.at ? { type: 'once' } : null;
    case 'event': {
      const max = Math.round(Number(d.perHour));
      return d.on.length && max >= 1 && max <= 30 ? { type: 'event', on: EVENTS.filter((x) => d.on.includes(x)), branch: (asksGithub(d) && d.branch.trim()) || null, max_per_hour: max } : null;
    }
  }
}

/** The editor over the window, when open. */
export function TaskEditorDialog() {
  const state = useApp((s) => s.taskEditor);
  if (!state) return null;
  return <TaskEditor key={state.schedule?.id ?? 'new'} state={state} />;
}

function TaskEditor({ state }: { state: TaskEditorState }) {
  const close = () => useApp.getState().openTaskEditor(null);
  const activeId = useApp((s) => s.activeId);
  const projectPath = useApp((s) => s.projectPath);
  const [d, setD] = useState<Draft>(() => draftOf(state));
  const [choices, setChoices] = useState<Choice[] | null>(null);
  const [busy, setBusy] = useState(false);
  /** The chain was read from the prompt: the user checks it before saving. */
  const [readChain, setReadChain] = useState(false);
  const set = (patch: Partial<Draft>) => setD((x) => ({ ...x, ...patch }));
  useEffect(() => {
    let live = true;
    const loaded = (c: Choice[]) => {
      if (!live) return;
      setChoices(c);
      const chain = state.fromChat ? chainFromText(state.prompt ?? '', c) : [];
      if (chain.length) {
        setD((x) => (x.chain.length ? x : { ...x, chain }));
        setReadChain(true);
      }
    };
    allChoices().then(loaded, () => live && setChoices([]));
    return () => {
      live = false;
    };
  }, [state]);

  const kind = kindOf(d);
  const sessionId = state.schedule?.session_id ?? activeId ?? '';
  const needsSession = d.mode === 'continue' && !sessionId;
  const valid = d.prompt.trim() !== '' && kind !== null && !needsSession;
  const spoken = useMemo(() => (choices ? chainFromText(d.prompt, choices) : []), [d.prompt, choices]);
  const offer = spoken.length > 0 && spoken.map(targetKey).join() !== d.chain.map(targetKey).join();
  const timesBad = d.when === 'times' && !d.raw && parseTimes(d.times) !== null && cronOf(d) === null;

  const save = async () => {
    if (!kind) return;
    setBusy(true);
    const schedule: NewSchedule = {
      session_id: sessionId,
      prompt: d.prompt.trim(),
      name: d.name.trim() || null,
      kind,
      at: d.when === 'once' ? new Date(d.at).getTime() : null,
      delay_minutes: null,
      every_minutes: null,
      max_runs: d.maxRuns ? Math.max(1, Math.round(Number(d.maxRuns))) : null,
      expires_at: d.ends ? new Date(`${d.ends}T23:59`).getTime() : null,
      mode: d.mode,
      project_path: d.mode === 'new_session' && !sessionId ? projectPath : null,
      chain: d.chain,
      notify: d.notify,
    };
    const app = useApp.getState();
    const ok = state.schedule ? await app.updateSchedule(state.schedule.id, schedule) : await app.createTask(schedule);
    setBusy(false);
    if (ok) close();
  };

  const move = (i: number, by: number) => {
    const chain = d.chain.slice();
    const [x] = chain.splice(i, 1);
    chain.splice(i + by, 0, x);
    set({ chain });
  };
  const known = choices ?? [];
  const pickable = known.filter((c) => !d.chain.some((x) => targetKey(x) === targetKey(c.target)));

  return (
    <Modal
      title={state.schedule ? t('task.edit') : t('task.new')}
      onClose={close}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={close}>{t('common.cancel')}</button>
          <button type="button" className="btn btn-primary btn-sm" disabled={!valid || busy} onClick={() => void save()}>
            {busy && <span className="spin" />}{state.schedule ? t('sched.save') : t('sched.create')}
          </button>
        </>
      }
    >
      <div className="task-ed">
        <label className="field">
          <span className="label">{t('task.name')}</span>
          <input className="input" value={d.name} maxLength={80} placeholder={d.prompt.split('\n')[0] || t('task.namePlaceholder')} onChange={(e) => set({ name: e.target.value })} />
        </label>
        <label className="field">
          <span className="label">{t('sched.prompt')}</span>
          <textarea className="input" rows={3} data-autofocus value={d.prompt} placeholder={t('task.promptHint')} onChange={(e) => set({ prompt: e.target.value })} />
        </label>
        {offer && (
          <div className="task-offer" role="status">
            <Icon name="node" size="sm" />
            <span className="trunc">{t('task.chainFromText', { chain: spoken.map((x) => targetLabel(x, known)).join(' → ') })}</span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => set({ chain: spoken })}>{t('task.useChain')}</button>
          </div>
        )}

        <div className="field">
          <span className="label">{t('task.when')}</span>
          <div className="seg task-seg task-when" role="group" aria-label={t('task.when')}>
            {(['every', 'times', 'loop', 'once', 'event'] as const).map((w) => (
              <button key={w} type="button" className={cx(d.when === w && 'on')} aria-pressed={d.when === w} onClick={() => set({ when: w })}>
                <Icon name={w === 'every' ? 'repeat' : w === 'times' ? 'calendar' : w === 'loop' ? 'refresh' : w === 'event' ? 'zap' : 'clock'} size="sm" />{t(`task.when.${w}`)}
              </button>
            ))}
          </div>
          {d.when === 'every' && (
            <div className="sched-when">
              <input className="input num" type="number" min={1} inputMode="numeric" aria-label={t('sched.every')} value={d.amount} onChange={(e) => set({ amount: e.target.value })} />
              <div className="seg" role="group" aria-label={t('sched.every')}>
                {(['minutes', 'hours'] as const).map((u) => (
                  <button key={u} type="button" className={cx(d.unit === u && 'on')} aria-pressed={d.unit === u} onClick={() => set({ unit: u })}>{t(u === 'minutes' ? 'sched.minutes' : 'sched.hours')}</button>
                ))}
              </div>
            </div>
          )}
          {d.when === 'times' && (
            <div className="task-times">
              {!d.raw && (
                <>
                  <div className="task-days" role="group" aria-label={t('task.days')}>
                    {WEEK.map((day) => {
                      const on = d.days.includes(day);
                      return (
                        <button key={day} type="button" className={cx('task-day', on && 'on')} aria-pressed={on} onClick={() => set({ days: on ? d.days.filter((x) => x !== day) : [...d.days, day] })}>
                          {dayName(day)}
                        </button>
                      );
                    })}
                  </div>
                  <input className="input" value={d.times} aria-label={t('task.times')} placeholder="09:00, 18:00" onChange={(e) => set({ times: e.target.value })} />
                  <span className={cx('hint', timesBad && 'err')}>{timesBad ? t('task.timesMinutes') : t('task.timesHint')}</span>
                </>
              )}
              {d.raw && (
                <>
                  <input className="input mono" value={d.cron} aria-label={t('task.cron')} placeholder="0 9 * * 1-5" onChange={(e) => set({ cron: e.target.value })} />
                  <span className="hint">{t('task.cronHint')}</span>
                </>
              )}
              <button type="button" className="btn btn-ghost btn-sm task-raw" onClick={() => set(d.raw ? { raw: false, ...(fromCron(d.cron) ? { days: fromCron(d.cron)!.days, times: fromCron(d.cron)!.times.join(', ') } : {}) } : { raw: true, cron: cronOf(d) ?? d.cron })}>
                <Icon name={d.raw ? 'calendar' : 'code'} size="sm" />{d.raw ? t('task.friendly') : t('task.asCron')}
              </button>
            </div>
          )}
          {d.when === 'loop' && (
            <>
              <div className="sched-when">
                <span className="t3">{t('task.loopFrom')}</span>
                <input className="input num" type="number" min={1} aria-label={t('task.loopMin')} value={d.loopMin} onChange={(e) => set({ loopMin: e.target.value })} />
                <span className="t3">{t('task.loopTo')}</span>
                <input className="input num" type="number" min={1} aria-label={t('task.loopMax')} value={d.loopMax} onChange={(e) => set({ loopMax: e.target.value })} />
                <span className="t3">{t('sched.minutes')}</span>
              </div>
              <span className="hint">{t('task.loopHint')}</span>
            </>
          )}
          {d.when === 'once' && <input className="input task-at" type="datetime-local" aria-label={t('task.at')} value={d.at} onChange={(e) => set({ at: e.target.value })} />}
          {d.when === 'event' && (
            <div className="task-events">
              <div className="task-ev-list" role="group" aria-label={t('task.events')}>
                {EVENTS.map((x) => (
                  <label key={x} className="cp-check">
                    <input type="checkbox" className="cb-native" checked={d.on.includes(x)} onChange={(e) => set({ on: e.target.checked ? [...d.on, x] : d.on.filter((y) => y !== x) })} />
                    <span>{eventName(x)}</span>
                  </label>
                ))}
              </div>
              {asksGithub(d) && <span className="hint">{t('task.eventHint')}</span>}
              <div className="task-ev-more">
                {asksGithub(d) && (
                  <label className="field">
                    <span className="label">{t('task.branch')}</span>
                    <input className="input" dir="ltr" value={d.branch} maxLength={200} placeholder={t('task.branchAll')} title={t('task.branchAll')} onChange={(e) => set({ branch: e.target.value })} />
                  </label>
                )}
                <label className="field">
                  <span className="label">{t('task.perHour')}</span>
                  <input className="input num" type="number" min={1} max={30} value={d.perHour} onChange={(e) => set({ perHour: e.target.value })} />
                </label>
              </div>
              <span className="hint">{t('task.eventRights')}</span>
            </div>
          )}
        </div>

        <div className="field">
          <span className="label">{t('task.where')}</span>
          <div className="seg task-seg" role="group" aria-label={t('task.where')}>
            {(['continue', 'new_session'] as const).map((m) => (
              <button key={m} type="button" className={cx(d.mode === m && 'on')} aria-pressed={d.mode === m} onClick={() => set({ mode: m })}>
                <Icon name={m === 'continue' ? 'chat' : 'plus'} size="sm" />{t(m === 'continue' ? 'task.sameSession' : 'task.newSession')}
              </button>
            ))}
          </div>
          <span className={cx('hint', needsSession && 'err')}>{needsSession ? t('task.needsSession') : t(d.mode === 'continue' ? 'task.sameSessionHint' : 'task.newSessionHint')}</span>
        </div>

        <div className="field">
          <span className="label">{t('task.engines')}</span>
          {d.chain.length > 0 && (
            <ol className="task-chain">
              {d.chain.map((target, i) => (
                <li key={targetKey(target)} className="task-link">
                  <span className="task-n num">{i + 1}</span>
                  <Icon name={target.kind === 'agent' ? 'term' : 'cpu'} size="sm" />
                  <span className="trunc">{targetLabel(target, known)}</span>
                  {target.kind === 'agent' && (
                    <input
                      className="input task-model"
                      value={target.model ?? ''}
                      placeholder={t('task.agentModel')}
                      aria-label={t('task.agentModel')}
                      onChange={(e) => set({ chain: d.chain.map((x, j) => (j === i && x.kind === 'agent' ? { ...x, model: e.target.value.trim() || null } : x)) })}
                    />
                  )}
                  <span className="task-link-a">
                    <IconButton small label={t('engines.up', { name: targetLabel(target, known) })} icon="up" disabled={i === 0} onClick={() => move(i, -1)} />
                    <IconButton small label={t('engines.remove', { name: targetLabel(target, known) })} icon="x" onClick={() => set({ chain: d.chain.filter((_, j) => j !== i) })} />
                  </span>
                </li>
              ))}
            </ol>
          )}
          <PickMenu
            side="bottom"
            title={t('task.addEngine')}
            loading={choices === null}
            empty={t('task.noEngines')}
            items={pickable.map((c) => ({ id: targetKey(c.target), label: c.label, icon: c.target.kind === 'agent' ? 'term' : 'cpu' }))}
            onPick={(item) => {
              const c = pickable.find((x) => targetKey(x.target) === item.id);
              if (c) set({ chain: [...d.chain, c.target] });
            }}
            trigger={(p) => (
              <button type="button" className="btn btn-secondary btn-sm task-add" {...p}>
                <Icon name="plus" size="sm" />{t('task.addEngine')}
              </button>
            )}
          />
          <span className={cx('hint', readChain && d.chain.length > 0 && 'ok')}>{readChain && d.chain.length > 0 ? t('task.chainRead') : d.chain.length ? t('task.chainHint') : t('task.chainEmpty')}</span>
        </div>

        <details className="task-more">
          <summary><Icon name="right" size="xs" />{t('task.more')}</summary>
          <div className="task-more-b">
            <label className="field">
              <span className="label">{t('task.maxRuns')}</span>
              <input className="input num" type="number" min={1} value={d.maxRuns} placeholder={t('task.noLimit')} onChange={(e) => set({ maxRuns: e.target.value })} />
            </label>
            <label className="field">
              <span className="label">{t('task.ends')}</span>
              <input className="input" type="date" value={d.ends} onChange={(e) => set({ ends: e.target.value })} />
            </label>
            <label className="cp-check">
              <input type="checkbox" className="cb-native" checked={d.notify} onChange={(e) => set({ notify: e.target.checked })} />
              <span>{t('task.notify')}</span>
            </label>
          </div>
        </details>
      </div>
    </Modal>
  );
}

