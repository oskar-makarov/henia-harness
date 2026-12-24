// Tasks of every session: what runs when, what the last run did and on which engine, and
// the controls to pause, run now, change or delete a task.
import { useMemo, useState } from 'react';
import type { RunTarget } from '@protocol/RunTarget';
import type { Schedule, ScheduleHook, TaskOutcome, TaskRun } from '../protocol/types';
import { bySoonest, useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { t } from '../i18n';
import { cx, fmtClock, fmtIn, fmtWhen } from '../lib/format';
import { BLOCK } from '../lib/pull';
import { describeKind, eventName, taskName, watchText } from '../lib/tasks';
import { CopyButton, Icon, IconButton, useNow } from '../components/ui';
import { shell } from '../lib/shell';

const KIND_ICON: Record<Schedule['kind']['type'], string> = { every: 'repeat', cron: 'calendar', self_paced: 'refresh', once: 'clock', event: 'zap' };

const OUTCOME: Record<TaskOutcome, { icon: string; cls: string }> = {
  running: { icon: 'play', cls: 'run' },
  finished: { icon: 'check', cls: 'ok' },
  needs_user: { icon: 'hourglass', cls: 'wait' },
  error: { icon: 'alert', cls: 'bad' },
  stopped: { icon: 'square', cls: 'idle' },
};

/** A short name of an engine of the chain: the agent's name, or the model. */
const chainName = (x: RunTarget) =>
  x.kind === 'agent' ? (x.model ? `${agentName(x.agent_id)} ${x.model}` : agentName(x.agent_id)) : x.kind === 'henia' ? x.model.split('/').pop()! : '';
const agentName = (id: string) => id.split(/[-_]/).map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join(' ');

/** Soonest active first, then paused, then done. */
const order = (s: Schedule) => (s.done ? 2 : s.paused ? 1 : 0);
const byOrder = (a: Schedule, b: Schedule) => order(a) - order(b) || bySoonest(a, b);

function Outcome({ run }: { run: TaskRun }) {
  const o = OUTCOME[run.outcome];
  return (
    <span className={cx('task-out', o.cls)}>
      <Icon name={o.icon} size="xs" />
      <span className="trunc">{t(`task.outcome.${run.outcome}`)}</span>
    </span>
  );
}

/** What happened, for a run that events started. */
function RunEvents({ run }: { run: TaskRun }) {
  return (
    <>
      {(run.events ?? []).map((x, i) => (
        <span key={i} className="task-sw">
          <Icon name="zap" size="xs" />
          <span className="trunc">{eventName(x.source)}{x.title && <>: <bdi>{x.title}</bdi></>}</span>
          {x.url?.startsWith('https://') && <IconButton small label={t('task.openEvent')} icon="ext" onClick={() => (shell ? void shell.openUrl(x.url!) : void window.open(x.url!, '_blank', 'noopener'))} />}
        </span>
      ))}
    </>
  );
}

/** Why the task cannot watch, and the branches it leaves alone. */
function Watch({ s }: { s: Schedule }) {
  const w = s.watch;
  if (!w || s.paused || s.done) return null;
  const b = w.block && BLOCK[w.block];
  return (
    <>
      {(b || w.error) && (
        <div className="alert warn" role="alert">
          <Icon name="alert" />
          <div className="grow">
            <b>{b ? t(b.title) : t('task.watchStopped')}</b>
            <p>{b ? t(b.text) : w.error}</p>
            {b?.command && <div className="pr-cmd"><code className="mono" dir="ltr">{b.command}</code><CopyButton text={b.command} /></div>}
          </div>
        </div>
      )}
      {w.held.length > 0 && <div className="alert warn"><Icon name="pause" /><p className="grow">{t('task.held', { branches: w.held.join(', ') })}</p></div>}
    </>
  );
}

/** The address a program on this computer calls. The secret is asked for when it is opened. */
function Hook({ id }: { id: string }) {
  const [hook, setHook] = useState<ScheduleHook | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = async (renew: boolean) => {
    try {
      const got = await transport.request({ type: 'GetScheduleHook', schedule_id: id, renew });
      if (got.type === 'ScheduleHook') setHook(got.hook);
      setError(null);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  return (
    <div className="task-hook">
      <button type="button" className="btn btn-ghost btn-sm task-hist-t" aria-expanded={!!hook} onClick={() => (hook ? setHook(null) : void load(false))}>
        <Icon name={hook ? 'down' : 'right'} size="xs" />{t('task.hook')}
      </button>
      {error && <span className="hint err">{error}</span>}
      {hook && (
        <div className="task-hook-b">
          <span className="hint">{t('task.hookHint')}</span>
          <div className="pr-cmd"><code className="mono trunc" dir="ltr">{hook.url}</code><CopyButton text={hook.url} /></div>
          <div className="pr-cmd"><span className="t3">{t('task.hookSecret')}</span><code className="mono" dir="ltr">••••••••{hook.secret.slice(-4)}</code><CopyButton text={hook.secret} /></div>
          <div className="task-hook-a">
            <CopyText text={`curl -X POST -H "Authorization: Bearer ${hook.secret}" --data "Hello" ${hook.url}`} />
            <button type="button" className="btn btn-ghost btn-sm" data-tip={t('task.hookRenewHint')} onClick={() => void load(true)}><Icon name="refresh" size="sm" />{t('task.hookRenew')}</button>
          </div>
        </div>
      )}
    </div>
  );
}

function CopyText({ text }: { text: string }) {
  const [done, setDone] = useState(false);
  return (
    <button type="button" className="btn btn-secondary btn-sm" onClick={() => void navigator.clipboard.writeText(text).then(() => setDone(true))}>
      <Icon name={done ? 'check' : 'copy'} size="sm" />{done ? t('common.copied') : t('task.hookCopy')}
    </button>
  );
}

/** One run in the history: when, how it ended, the engines it went through. */
function RunLine({ run }: { run: TaskRun }) {
  return (
    <li className="task-run">
      <span className="task-run-h">
        <span className="num t3">{fmtWhen(run.started_at)} · {fmtClock(run.started_at)}</span>
        <Outcome run={run} />
        {run.engine_label && <span className="chip task-eng"><Icon name="cpu" size="xs" /><span className="trunc">{run.engine_label}</span></span>}
      </span>
      <RunEvents run={run} />
      {run.switches.map((sw, i) => (
        <span key={i} className="task-sw">
          <Icon name="node" size="xs" />
          <span className="trunc">{t(`task.switch.${sw.cause}`, { from: sw.from_label, to: sw.to_label })}</span>
        </span>
      ))}
      {run.summary && <span className="task-sum trunc">{run.summary}</span>}
    </li>
  );
}

/** A task with its state, last result and controls. `inSession` leaves out the session. */
export function TaskCard({ s, inSession }: { s: Schedule; inSession?: boolean }) {
  useNow(30_000);
  const [open, setOpen] = useState(false);
  const session = useApp((st) => st.summaries.find((x) => x.id === s.session_id));
  const app = useApp.getState();
  const last = s.history[s.history.length - 1];
  const running = last?.outcome === 'running';
  const when = s.done ? t('task.done') : s.paused ? t('task.paused') : running ? t('task.runningNow') : s.kind.type === 'event' ? watchText(s) : t('sched.next', { in: fmtIn(s.next_run), clock: fmtClock(s.next_run) });
  return (
    <div className={cx('tcard', s.paused && 'is-paused', s.done && 'is-done')} data-task={s.id}>
      <div className="task-h">
        <span className="tool-ic k-sea"><Icon name={s.paused ? 'pause' : KIND_ICON[s.kind.type]} /></span>
        <span className="task-m">
          <span className="trunc med">{taskName(s)}</span>
          <small className="trunc">
            {describeKind(s.kind)}
            {' · '}{when}
            {s.runs > 0 && ' · ' + t('sched.runs', { count: s.runs })}
            {s.created_by === 'agent' && ' · ' + t('sched.byAgent')}
          </small>
        </span>
        <span className="srow-a">
          {!s.done && <IconButton small label={s.paused ? t('task.resume') : t('task.pause')} icon={s.paused ? 'play' : 'pause'} onClick={() => void app.pauseSchedule(s.id, !s.paused)} />}
          <IconButton small label={t('task.runNow')} icon="arrow" disabled={running} onClick={() => void app.runScheduleNow(s.id)} />
          <IconButton small label={t('sched.edit')} icon="pencil" onClick={() => app.openTaskEditor({ schedule: s })} />
          <IconButton small label={t('task.delete')} icon="trash" onClick={() => void app.cancelSchedule(s.id)} />
        </span>
      </div>
      <div className="task-b">
        {(s.chain.length > 0 || s.mode === 'new_session' || (!inSession && session)) && (
          <div className="task-tags">
            {s.chain.length > 0 && (
              <span className="chip task-chainchip" data-tip={t('task.chainHint')}>
                <Icon name="node" size="xs" />
                <span className="trunc">{s.chain.map(chainName).join(' › ')}</span>
              </span>
            )}
            {s.mode === 'new_session' && <span className="chip"><Icon name="plus" size="xs" /><span className="trunc">{t('task.newSession')}</span></span>}
            {!inSession && session && (
              <button type="button" className="chip task-ses" onClick={() => void app.open(session.id).then(() => app.setView('session'))}>
                <Icon name="chat" size="xs" /><span className="trunc">{session.title}</span>
              </button>
            )}
          </div>
        )}
        <Watch s={s} />
        {last && (
          <div className="task-last">
            <Outcome run={last} />
            {last.engine_label && <span className="chip task-eng"><Icon name="cpu" size="xs" /><span className="trunc">{last.engine_label}</span></span>}
            {last.switches.length > 0 && <span className="t3 task-swn"><Icon name="node" size="xs" />{t('task.switches', { count: last.switches.length })}</span>}
            {last.summary && <span className="task-sum trunc">{last.summary}</span>}
          </div>
        )}
        {s.kind.type === 'event' && s.kind.on.includes('webhook') && !remoteClient && <Hook id={s.id} />}
        {s.history.length > 0 && (
          <button type="button" className="btn btn-ghost btn-sm task-hist-t" aria-expanded={open} onClick={() => setOpen(!open)}>
            <Icon name={open ? 'down' : 'right'} size="xs" />{t('task.history', { count: s.history.length })}
          </button>
        )}
        {open && (
          <ol className="task-hist">
            {s.history.slice().reverse().map((run) => <RunLine key={`${run.session_id}-${run.started_at}`} run={run} />)}
          </ol>
        )}
      </div>
    </div>
  );
}

export function Tasks() {
  const all = useApp((s) => s.schedules);
  const summaries = useApp((s) => s.summaries);
  const openEditor = useApp((s) => s.openTaskEditor);
  const [q, setQ] = useState('');
  const shown = useMemo(() => {
    const words = q.trim().toLowerCase().split(/\s+/).filter(Boolean);
    const text = (s: Schedule) => `${taskName(s)} ${s.prompt} ${summaries.find((x) => x.id === s.session_id)?.title ?? ''}`.toLowerCase();
    return all.filter((s) => words.every((w) => text(s).includes(w))).sort(byOrder);
  }, [all, q, summaries]);
  return (
    <div className="stackg set-page wide">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('nav.tasks')}</h4><p className="trunc">{t('task.note')}</p></div>
        {all.length > 0 && <span className="in-wrap w-search"><Icon name="search" /><input className="input" value={q} aria-label={t('task.search')} placeholder={t('task.search')} onChange={(e) => setQ(e.target.value)} /></span>}
        <button type="button" className="btn btn-primary" onClick={() => openEditor({})}><Icon name="plus" />{t('task.new')}</button>
      </div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in">
          {!all.length ? (
            <div className="empty nest set-empty">
              <span className="ic"><Icon name="clock" /></span>
              <b>{t('task.none')}</b>
              <p>{t('task.noneText')}</p>
              <button type="button" className="btn btn-secondary btn-sm" onClick={() => openEditor({})}><Icon name="plus" size="sm" />{t('task.new')}</button>
            </div>
          ) : !shown.length ? (
            <div className="empty nest set-empty">
              <span className="ic"><Icon name="search" /></span>
              <b>{t('sessions.nothingFound')}</b>
            </div>
          ) : (
            <div className="task-list">{shown.map((s) => <TaskCard key={s.id} s={s} />)}</div>
          )}
        </div>
      </div>
    </div>
  );
}
