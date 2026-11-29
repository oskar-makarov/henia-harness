import { useState } from 'react';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { TaskCard } from '../screens/Tasks';
import { Icon } from './ui';

type Unit = 'minutes' | 'hours';
const UNIT_MINUTES: Record<Unit, number> = { minutes: 1, hours: 60 };

/**
 * A quick task for the active session from the composer: once or every so often. The task
 * editor has everything else: times of day, loops, a new session per run, the engines.
 */
export function ScheduleForm({ prompt = '', onDone }: { prompt?: string; onDone: (created: boolean) => void }) {
  const { createSchedule, openTaskEditor } = useApp.getState();
  const [text, setText] = useState(prompt);
  const [repeat, setRepeat] = useState(false);
  const [amount, setAmount] = useState('2');
  const [unit, setUnit] = useState<Unit>('hours');
  const [busy, setBusy] = useState(false);
  const minutes = Math.round(Number(amount) * UNIT_MINUTES[unit]);
  const valid = text.trim() !== '' && Number.isFinite(minutes) && minutes >= 1;

  const save = async () => {
    setBusy(true);
    const ok = await createSchedule({
      prompt: text.trim(),
      at: null,
      delay_minutes: repeat ? null : minutes,
      every_minutes: repeat ? minutes : null,
      max_runs: null,
      expires_at: null,
      chain: [],
    });
    setBusy(false);
    if (ok) onDone(true);
  };

  return (
    <div className="sched-form">
      <label className="field">
        <span className="label">{t('sched.prompt')}</span>
        <textarea className="input" rows={3} value={text} placeholder={t('sched.promptHint')} onChange={(e) => setText(e.target.value)} />
      </label>
      <div className="seg" role="group" aria-label={t('sched.open')}>
        <button type="button" className={cx(!repeat && 'on')} aria-pressed={!repeat} onClick={() => setRepeat(false)}>{t('sched.once')}</button>
        <button type="button" className={cx(repeat && 'on')} aria-pressed={repeat} onClick={() => setRepeat(true)}><Icon name="repeat" size="sm" />{t('sched.repeat')}</button>
      </div>
      <div className="field">
        <span className="label">{repeat ? t('sched.every') : t('sched.in')}</span>
        <div className="sched-when">
          <input className="input num" type="number" min={1} inputMode="numeric" aria-label={repeat ? t('sched.every') : t('sched.in')} value={amount} onChange={(e) => setAmount(e.target.value)} />
          <div className="seg" role="group" aria-label={repeat ? t('sched.every') : t('sched.in')}>
            {(['minutes', 'hours'] as const).map((u) => (
              <button key={u} type="button" className={cx(unit === u && 'on')} aria-pressed={unit === u} onClick={() => setUnit(u)}>{t(u === 'minutes' ? 'sched.minutes' : 'sched.hours')}</button>
            ))}
          </div>
        </div>
      </div>
      <div className="sched-f">
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => { onDone(false); openTaskEditor({ prompt: text, kind: repeat ? { type: 'every', minutes } : undefined }); }}>
          <Icon name="sliders" size="sm" />{t('task.allOptions')}
        </button>
        <span className="grow" />
        <button type="button" className="btn btn-primary btn-sm" disabled={!valid || busy} onClick={() => void save()}>
          {busy && <span className="spin" />}{t('sched.create')}
        </button>
      </div>
    </div>
  );
}

/** The tasks of the active session in the context panel. */
export function SchedulesPane() {
  const sessionId = useApp((s) => s.activeId);
  const all = useApp((s) => s.schedules);
  const { openTaskEditor, setView } = useApp.getState();
  const list = all.filter((x) => x.session_id === sessionId);
  return (
    <>
      {list.length ? (
        <div className="rp-files sched-list">
          {list.map((s) => <TaskCard key={s.id} s={s} inSession />)}
        </div>
      ) : (
        <div className="rp-empty">
          <div className="empty nest">
            <span className="ic"><Icon name="clock" /></span>
            <b>{t('sched.empty')}</b>
            <p>{t('sched.emptyText')}</p>
          </div>
        </div>
      )}
      <div className="rp-foot">
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => openTaskEditor({})}><Icon name="plus" size="sm" />{t('task.new')}</button>
        <span className="grow" />
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setView('tasks')}><Icon name="list" size="sm" />{t('task.all')}</button>
      </div>
    </>
  );
}

