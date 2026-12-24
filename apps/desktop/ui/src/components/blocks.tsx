import { memo, useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { ChildReportCard } from './ChildReportCard';
import { PendingChildReports } from './PendingChildReports';
import { queuedChildReport } from '../lib/childReport';
import { openDocument } from '../lib/documents';
import { agentOn } from '../lib/agentPrefs';
import { splitWarnings } from '../lib/agentText';
import type { LimitWait, PlanStatus } from '../protocol/types';
import type { ToolResult } from '../protocol/types';
import type { WaitCondition } from '@protocol/WaitCondition';
import type { WaitInfo } from '@protocol/WaitInfo';
import { parseDiff, permissionText, type DiffLine, type ErrorKind, type ToolView } from '../protocol/tools';
import type { Decision, FeedItem, SessionState, ToolCall } from '../state/reducer';
import { isLive, type Subagent, type SubagentStatus } from '../state/view';
import { useActive, useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import type { EngineTarget } from '@protocol/EngineTarget';
import { hasEngines, targetKey } from '../lib/engines';
import { targetLabel } from '../lib/appTarget';
import { useChildren } from '../state/children';
import { fmtList, t, type Key } from '../i18n';
import { fmtMemory } from '../lib/memorySize';
import { coreText } from '../i18n/core';
import { enterAllows, simplePermission } from '../lib/attention';
import { useIsolationHint, withoutNote } from '../lib/sandbox';
import { useSettled } from '../lib/settled';
import { isSignInError, startSignIn } from '../lib/signin';
import { useAttention } from '../state/attention';
import { cx, fmtClock, fmtDecimal, fmtCost, fmtDuration, fmtMessageTime, fmtSpan, fmtTokens } from '../lib/format';
import { DocumentCards, Markdown } from './Markdown';
import { fileName, splitAttachments } from '../lib/attachments';
import { AttachmentCard } from './AttachmentCard';
import { actionSummary, type ActionItem } from '../lib/feedGroups';
import { ModelMenu } from './Composer';
import { CopyButton, Elapsed, Icon, IconButton, Mark, useNow, type MenuTrigger } from './ui';
import { PickMenu } from './PickMenu';
import { AppShotCard, ImageGrid, ShotCard, UiCheckCard, VideoCard } from './Widgets';
import { CaptureCard, MqttCard, SerialCard, SimulatorCard } from './Hardware';
import { EvidenceButton, EvidenceCard } from './Evidence';
import { AppLogsCard, GateLine, LogsBadge, useLastAppView, VisualCard } from './Quality';
import { budgetNoticeText } from './Budget';
import { UserText } from './UserText';
import { EditMessage, MessageActions, useHistoryUi } from './History';

type Item<T extends FeedItem['type']> = Extract<FeedItem, { type: T }>;

// ---------- Shared pieces ----------

const Reins = () => (
  <span className="reins" aria-hidden="true"><i /><i /><i /></span>
);

/** Status mark of a plan step or a task: shape and colour together. */
export function StepMark({ status }: { status: PlanStatus }) {
  if (status === 'completed') return <span className="st ok"><Icon name="check" /></span>;
  return <span className={cx('st', status === 'in_progress' ? 'run' : 'idle')} />;
}

/** Command output with test results tinted, as in a terminal. */
export function TermText({ text, ok = 's' }: { text: string; ok?: string }): ReactNode {
  return text.split(/\b(ok|FAILED|error)\b/).map((part, i) =>
    part === 'ok' ? <span key={i} className={ok}>{part}</span> : part === 'FAILED' || part === 'error' ? <span key={i} className="del">{part}</span> : part,
  );
}

export function DiffLines({ lines }: { lines: DiffLine[] }) {
  return lines.map((l, i) => (
    <div key={i} className={cx('dl', l.t)}>
      <span>{l.t === 'd' ? l.old : l.new}</span>
      <span>{l.t === 'a' ? '+' : l.t === 'd' ? '-' : ''}</span>
      <span>{l.text}</span>
    </div>
  ));
}

// ---------- Messages ----------

const Reasoning = ({ text, active }: { text: string; active: boolean }) => (
  <details className="disc think">
    <summary>
      <Icon name="right" size="sm" />
      {active && <Reins />}
      <span className={cx(active && 'sheen')}>{active ? t('feed.thinking') : t('feed.thoughtProcess')}</span>
    </summary>
    <pre>{text}</pre>
  </details>
);

const Assistant = ({ item }: { item: Item<'assistant'> }) => {
  const thinking = item.streaming && !item.text;
  const [warnings, text] = splitWarnings(item.text);
  return (
    <>
      {item.first && (
        <div className="who">
          <Mark />
          <b>{t('app.name')}</b>
          {item.model && <span>{item.model}</span>}
        </div>
      )}
      {item.reasoning ? (
        <Reasoning text={item.reasoning} active={thinking} />
      ) : (
        thinking && <div className="live"><Reins /><span className="sheen">{t('feed.thinking')}</span></div>
      )}
      {warnings.map((w, i) => <div key={i} className="live agent-warn"><Icon name="alert" size="sm" /><span>{w}</span></div>)}
      {text.trim() && <div className="msg-a"><Markdown text={text} streaming={item.streaming} /></div>}
      {!item.streaming && <DocumentCards text={text} />}
      {item.interrupted && <div className="live cut"><Icon name="stop" size="sm" /><span>{t('feed.interrupted')}</span></div>}
      {!thinking && <div className="msg-foot">
        {!item.streaming && text && <CopyButton text={text} />}
        <time className="message-time" dateTime={new Date(item.at).toISOString()}>{fmtMessageTime(item.at)}</time>
        {!item.streaming && <MessageActions item={item} />}
      </div>}
    </>
  );
};

const User = ({ item }: { item: Item<'user'> }) => {
  const editing = useHistoryUi((s) => s.editing === item.id);
  if (editing) return <EditMessage id={item.id} text={item.text} />;
  const sent = splitAttachments(item.text);
  return (
    <div className="msg-u-wrap">
      <MessageActions item={item} />
      <div className="msg-u-stack">
        <div className={cx('msg-u', (item.interjected || item.scheduled) && 'now')}>
          {item.interjected && <span className="msg-tag"><Icon name="arrow" size="xs" />{t('feed.sentNow')}</span>}
          {item.scheduled && <span className="msg-tag"><Icon name="clock" size="xs" />{t('sched.mark')}</span>}
          {sent.text && <UserText text={sent.text} />}
          {sent.files.length > 0 && (
            <span className="msg-files">
              {sent.files.map((path) => (
                <AttachmentCard key={path} path={path} name={fileName(path)} />
              ))}
            </span>
          )}
        </div>
        <div className="msg-foot">
          {sent.text && <CopyButton text={sent.text} />}
          <time className="message-time" dateTime={new Date(item.at).toISOString()}>{fmtMessageTime(item.at)}</time>
        </div>
      </div>
    </div>
  );
};

// ---------- Limit waits ----------

const PAUSE_TITLE: Record<LimitWait['kind'], Key> = { reset: 'pause.reset', backoff: 'pause.backoff', balance: 'pause.balance', offline: 'pause.offline' };
const PAUSE_END: Record<'auto' | 'manual' | 'cancelled', Key> = { auto: 'pause.resumedAuto', manual: 'pause.resumedManual', cancelled: 'pause.cancelled' };

/** When the wait ends, in words. */
function waitWhen(w: LimitWait, now: number): string {
  const span = w.until === null ? '' : fmtSpan(w.until - now);
  if (w.kind === 'balance') return t('pause.balanceWhen');
  if (w.kind === 'offline') return w.until === null ? t('pause.offlineWhenNow') : t('pause.offlineWhen', { attempt: w.attempt, span });
  if (w.kind === 'backoff') return w.until === null ? t('pause.backoffUnknown', { attempt: w.attempt }) : t('pause.backoffWhen', { attempt: w.attempt, span });
  return w.until === null ? t('pause.resetUnknown') : t('pause.resetWhen', { span, clock: fmtClock(w.until) });
}

/** A turn paused by a limit: what happened, when it ends, what happens then, and what to do. */
function Pause({ item }: { item: Item<'pause'> }) {
  const now = useNow();
  const { continueNow, cancelWait } = useApp.getState();
  const providers = useApp((s) => s.providers);
  if (item.end) {
    return (
      <div className={cx('live', item.end.how === 'cancelled' && 'cut')}>
        <Icon name={item.end.how === 'cancelled' ? 'stop' : 'hourglass'} size="sm" />
        <span>{t(PAUSE_END[item.end.how], { span: fmtSpan(item.end.at - item.at) })}</span>
      </div>
    );
  }
  const w = item.wait;
  const balance = w.kind === 'balance';
  const offline = w.kind === 'offline';
  const [kind, id] = w.engine.split(':');
  const engine = kind === 'provider' ? (providers.find((p) => p.id === id)?.name ?? id) : id;
  return (
    <div className={cx('pause nest', balance && 'bal', offline && 'off')} role="status">
      <div className="pause-h">
        <Icon name={balance ? 'wallet' : offline ? 'offline' : 'hourglass'} />
        <b>{t(PAUSE_TITLE[w.kind])}</b>
        <span className="t3 xs trunc">{t('pause.from', { engine })}</span>
      </div>
      <div className="pause-b">
        <p className="pause-when">{waitWhen(w, now)}</p>
        {!balance && <p>{offline ? t('pause.offlineNext') : w.until === null ? t('pause.nextManual') : t('pause.nextAuto')}</p>}
        {w.message && <div className="cmd path">{w.message}</div>}
        <p className="xs t3">{t('pause.queued')}</p>
      </div>
      <div className="pause-f">
        <button type="button" className="btn btn-primary btn-sm" onClick={() => continueNow()}>
          <Icon name="refresh" size="sm" />{balance ? t('pause.continue') : offline ? t('pause.sendNow') : t('pause.resume')}
        </button>
        {(hasEngines() ? (
          <ContinueOn />
        ) : (
          <ModelMenu
            onPick={(provider_id, model) => continueNow({ provider_id, model })}
            trigger={(p) => (
              <button type="button" className="btn btn-secondary btn-sm" {...p}>
                <Icon name="cpu" size="sm" />{t('pause.switch')}
              </button>
            )}
          />
        ))}
        <span className="grow" />
        <button type="button" className="btn btn-ghost btn-sm" onClick={cancelWait}>{t('pause.cancel')}</button>
      </div>
    </div>
  );
}

/** "Continue on": the same task on another engine or subscription, the limited ones marked. */
function ContinueOn() {
  return (
    <EngineMenu
      others
      trigger={(p) => (
        <button type="button" className="btn btn-secondary btn-sm" {...p}>
          <Icon name="cpu" size="sm" />{t('pause.continueOn')}<Icon name="down" size="xs" />
        </button>
      )}
    />
  );
}

/** One row per engine: a CLI agent or an API provider. A provider goes on with the model the
    session had there, else the default one, else the first it lists. Models are picked in the
    composer. */
export function engineRows(targets: EngineTarget[], session: { provider_id: string | null; model: string | null }, def: { provider_id: string; model: string } | null) {
  const rows = new Map<string, { target: EngineTarget['target']; label: string; current: boolean; limited_until: number | null }>();
  for (const x of targets) {
    if (x.target.kind === 'agent' && !agentOn(x.target.agent_id)) continue;
    const key = x.target.kind === 'agent' ? `agent:${x.target.agent_id}` : x.target.kind === 'henia' ? `henia:${x.target.provider_id}` : targetKey(x.target);
    const label = x.label;
    const prev = rows.get(key);
    const better = (() => {
      if (!prev) return true;
      if (x.current) return true;
      if (x.target.kind === 'agent') return x.target.model === null && !prev.current;
      if (x.target.kind === 'henia' && !prev.current) {
        const pv = prev.target.kind === 'henia' ? prev.target.model : null;
        const own = (m: string | null) => session.provider_id === (x.target as { provider_id: string }).provider_id && m === session.model;
        const isDef = (m: string | null) => def?.provider_id === (x.target as { provider_id: string }).provider_id && m === def.model;
        return (own(x.target.model) && !own(pv)) || (isDef(x.target.model) && !own(pv) && !isDef(pv));
      }
      return false;
    })();
    const current = (prev?.current ?? false) || x.current;
    const limited = x.limited_until ?? prev?.limited_until ?? null;
    if (better) rows.set(key, { target: x.target, label, current, limited_until: limited });
    else if (prev) rows.set(key, { ...prev, current, limited_until: limited });
  }
  return [...rows.entries()].map(([key, r]) => ({ key, ...r }));
}

/** The engines a session can go on with, behind any trigger: the pause card and the engine
    chip. `others` leaves out the one the session runs on. */
export function EngineMenu({ trigger, others }: { trigger: MenuTrigger; others?: boolean }) {
  const id = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const def = useApp((s) => s.defaultModel);
  const providers = useApp((s) => s.providers);
  const provider_id = useActive((s) => s.summary.provider_id) ?? null;
  const model = useActive((s) => s.summary.model) ?? null;
  const [targets, setTargets] = useState<EngineTarget[] | null>(null);
  const load = () => {
    if (id) transport.request({ type: 'ListEngineTargets', session_id: id }).then((r) => setTargets(r.targets), () => setTargets([]));
  };
  const rows = engineRows(targets ?? [], { provider_id, model }, def).filter((r) => !others || !r.current);
  return (
    <PickMenu
      side="bottom"
      title={t('engines.pick')}
      loading={targets === null}
      empty={t('pause.noTargets')}
      onOpen={load}
      items={rows.map((r) => ({
        id: r.key,
        // A provider row names the provider, with the model it goes on with as the note.
        label: r.target.kind === 'henia' ? (providers.find((p) => p.id === (r.target as { provider_id: string }).provider_id)?.name ?? r.label) : r.label,
        icon: r.target.kind === 'agent' ? 'term' : 'cpu',
        selected: r.current,
        note: r.target.kind === 'henia' ? r.label : null,
        end: r.limited_until != null ? <span className="xs">{t('pause.limitedUntil', { clock: fmtClock(r.limited_until) })}</span> : null,
      }))}
      onPick={(item) => {
        const row = rows.find((r) => r.key === item.id);
        if (id && row && !row.current) transport.request({ type: 'ContinueOn', session_id: id, target: row.target }).catch(fail);
      }}
      footer={(close) => <div className="mh xs t3 wrap" onClick={close}>{t('pause.continueOnNote')}</div>}
      trigger={trigger}
    />
  );
}

// ---------- Engines: handoff and review ----------

/** One quiet line where the session went on on another engine, the package on demand. */
function HandoffLine({ item }: { item: Item<'handoff'> }) {
  const h = item.handoff;
  const [open, setOpen] = useState(false);
  const from = h.from_label;
  const to = h.to_label;
  const text =
    h.reason === 'chain'
      ? t(h.cause === 'balance' ? 'handoff.lineBalance' : h.cause === 'unavailable' ? 'handoff.lineUnavailable' : 'handoff.line', { to, from })
      : h.reason === 'return'
        ? t('handoff.lineReturn', { to })
        : h.reason === 'role'
          ? t('handoff.lineRole', { to })
          : h.reason === 'manual'
            ? t('handoff.lineManual', { to })
            : t('handoff.line', { to, from });
  return (
    <div className="compacted" role="note">
      <button type="button" className="live compacted-h" aria-expanded={open} disabled={!h.package} onClick={() => setOpen(!open)} aria-label={h.package ? (open ? t('handoff.hidePackage') : t('handoff.showPackage', { to })) : text}>
        <Icon name="node" size="sm" />
        <span className="trunc">{text}{h.reason === 'auto' ? `, ${t('handoff.auto')}` : h.reason === 'chain' ? `, ${t('handoff.chain')}` : ''}</span>
        {h.package && <Icon name={open ? 'down' : 'right'} size="xs" />}
      </button>
      {open && h.package && <div className="compacted-b"><Markdown text={h.package} /></div>}
    </div>
  );
}

/** The review engine's verdict: one line, comments when opened. */
function ReviewBlock({ item }: { item: Item<'review'> }) {
  const r = item.review;
  const [open, setOpen] = useState(false);
  const title = r.verdict === 'approve' ? t('review.approve') : r.verdict === 'changes' ? t('review.changes') : t('review.unclear');
  return (
    <div className={cx('compacted review', r.verdict)} role="note">
      <button type="button" className="live compacted-h" aria-expanded={open} aria-label={open ? t('review.hide') : t('review.show')} onClick={() => setOpen(!open)}>
        <Icon name={r.verdict === 'approve' ? 'check' : r.verdict === 'changes' ? 'pencil' : 'info'} size="sm" />
        <span className="trunc"><b>{title}</b>{r.summary ? `. ${r.summary}` : ''}</span>
        <span className="xs t3 trunc">{t('review.by', { engine: r.engine_label })}{r.cost_usd != null ? ` · ${fmtCost(r.cost_usd)}` : ''}</span>
        <Icon name={open ? 'down' : 'right'} size="xs" />
      </button>
      {open && (
        <div className="compacted-b">
          {r.comments.length > 0 && <ul className="review-list">{r.comments.map((c, i) => <li key={i}><Markdown text={c} /></li>)}</ul>}
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => void useApp.getState().open(r.session_id)}>
            <Icon name="right" size="sm" />{t('review.openSession')}
          </button>
        </div>
      )}
    </div>
  );
}

// ---------- Tool cards ----------

const TOOL: Record<ToolView, { cat: string; icon: string }> = {
  read: { cat: 'k-sky', icon: 'file' },
  edit: { cat: 'k-clay', icon: 'pencil' },
  run: { cat: 'k-sea', icon: 'term' },
  search: { cat: 'k-moss', icon: 'search' },
  plan: { cat: 'k-acc', icon: 'list' },
  mcp: { cat: 'k-plum', icon: 'node' },
  browser: { cat: 'k-sky', icon: 'globe' },
  screen: { cat: 'k-rose', icon: 'monitor' },
  image: { cat: 'k-rose', icon: 'image' },
  web: { cat: 'k-sea', icon: 'globe' },
  app: { cat: 'k-sky', icon: 'eye' },
  check: { cat: 'k-moss', icon: 'grid' },
  serial: { cat: 'k-clay', icon: 'zap' },
  camera: { cat: 'k-rose', icon: 'camera' },
  mqtt: { cat: 'k-sea', icon: 'chart' },
  sim: { cat: 'k-plum', icon: 'cpu' },
};

const lineCount = (text: string) => (text ? text.split('\n').length : 0);
const refused = (call: ToolCall) => call.is_error && call.result?.kind === 'text' && call.result.text.includes('did not allow');

function toolMeta(call: ToolCall): ReactNode {
  const r = call.result;
  if (!r) return <><Reins /><Elapsed since={call.at} /></>;
  if (call.is_error) return <span className="del">{refused(call) ? t('tool.denied') : t('tool.failed')}</span>;
  if (r.kind === 'text') return <span>{call.name === 'update_plan' ? t('tool.updated') : t('tool.lines', { count: lineCount(r.text) })}</span>;
  if (r.kind === 'diff') {
    const d = parseDiff(r.diff);
    return <><span className="add num">+{d.added}</span>{d.removed > 0 && <span className="del num">-{d.removed}</span>}</>;
  }
  if (r.kind === 'images') return <span>{t('tool.images', { count: r.images.length })}</span>;
  if (r.kind === 'videos') return <span>{t('media.videos', { count: r.videos.length })}</span>;
  if (r.kind === 'browser') return <span className="trunc">{r.title || r.url}</span>;
  if (r.kind === 'app_view') return <span className="num">{t('tool.imageSize', { width: r.width, height: r.height })}</span>;
  if (r.kind === 'ui_check') {
    const errors = r.findings.some((f) => f.severity === 'error');
    return <span className={cx('num', r.findings.length ? (errors ? 'del' : 'warnc') : 'add')}>{r.findings.length ? t('uicheck.count', { count: r.findings.length }) : t('uicheck.clean')}</span>;
  }
  if (r.kind === 'file') return <><span className={cx('badge sq', r.action === 'read' ? '' : 'ok')}>{t(`file.${r.action}`)}</span><span className="num">{fmtBytes(r.size)}</span></>;
  if (r.kind === 'serial') return <span className="num">{t('tool.lines', { count: r.lines.length })}</span>;
  if (r.kind === 'capture') return <span className="num">{t('hw.shots', { count: r.shots.length })}</span>;
  if (r.kind === 'mqtt') return <span className="num">{t('hw.messages', { count: r.messages.length })}</span>;
  if (r.kind === 'simulator') return <span className={r.state === 'failed' ? 'del' : r.state === 'running' ? 'warnc' : 'add'}>{t(`sim.${r.state}`)}</span>;
  if (r.kind === 'visual') {
    const changed = r.screens.filter((s) => s.state === 'changed').length;
    if (r.mode === 'baseline') return <span className="num">{t('visual.baselineOf', { total: r.screens.length })}</span>;
    return <span className={cx('num', changed ? 'warnc' : 'add')}>{changed ? t('visual.summary', { changed, total: r.screens.length }) : t('visual.allSame')}</span>;
  }
  if (r.kind === 'app_logs') {
    const errors = r.entries.filter((e) => e.level === 'error').length;
    const warnings = r.entries.length - errors;
    return <span className={cx('num', errors ? 'del' : warnings ? 'warnc' : 'add')}>{r.entries.length ? t('logs.counts', { errors, warnings }) : t('logs.none')}</span>;
  }
  const status = r.exit_code === null ? (r.timed_out ? t('tool.timedOut') : t('tool.killed')) : t('tool.exit', { code: r.exit_code });
  return <><span className={r.exit_code === 0 ? 'add' : 'del'}>{status}</span><span>{fmtDuration(call.duration_ms)}</span></>;
}

/** Under a failed command, when a write outside the project may be why. */
function IsolationHint({ failed, output }: { failed: boolean; output: string }) {
  const setView = useApp((s) => s.setView);
  if (!useIsolationHint(failed, output)) return null;
  return (
    <div className="tool-f">
      <Icon name="shield" size="sm" />
      <span className="grow">{t('isolation.hint')}</span>
      <button type="button" className="btn btn-ghost btn-sm" onClick={() => setView('isolation')}>{t('isolation.allowFolder')}</button>
    </div>
  );
}

function ToolBody({ call }: { call: ToolCall }) {
  const setPanel = useApp((s) => s.setPanel);
  const r = call.result;
  if (!r || r.kind === 'command') {
    const out = withoutNote(r ? r.output : call.output);
    return (
      <>
        <pre className="scroll"><TermText text={out} />{!r && <span className="caret" />}</pre>
        {r && <IsolationHint failed={r.exit_code !== 0} output={out} />}
        {r && (
          <div className="tool-f">
            <span>
              {r.exit_code === null ? (r.timed_out ? t('tool.timedOutKilled') : t('tool.processKilled')) : t('tool.finishedWith', { code: r.exit_code })}
              {r.truncated && t('tool.shortened')}
            </span>
            <span className="grow" />
            <CopyButton text={out} label={t('tool.copyOutput')} />
          </div>
        )}
      </>
    );
  }
  if (r.kind === 'diff') {
    return (
      <>
        <div className="diff scroll"><DiffLines lines={parseDiff(r.diff).lines} /></div>
        <div className="tool-f">
          <span className="trunc">{t('tool.appliedTo', { path: r.path })}</span>
          <span className="grow" />
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setPanel(true, 'changes', r.path)}>{t('tool.openDiff')}</button>
        </div>
      </>
    );
  }
  if (r.kind === 'file') return <FileCard r={r} onDiff={() => setPanel(true, 'changes', r.path)} />;
  if (r.kind === 'browser') {
    // What the page was after the step, with its shot unless the card shows it already.
    return (
      <>
      {call.view !== 'screen' && <ShotCard r={r} action={call.title} />}
      <dl className="kv">
        <dt>{t('tool.page')}</dt>
        <dd>{r.title}</dd>
        <dt>{t('tool.address')}</dt>
        <dd>{r.url}</dd>
        {r.text && <><dt>{t('tool.pageText')}</dt><dd>{r.text}</dd></>}
      </dl>
      </>
    );
  }
  if (r.kind === 'app_view') {
    // The outline the agent read, with the selectors it can act on.
    return (
      <>
        <pre className="scroll">{r.outline}</pre>
        <div className="tool-f">
          <span className="trunc">{r.title || r.url}</span>
          <span className="grow" />
          <CopyButton text={r.outline} label={t('tool.copyResult')} />
        </div>
      </>
    );
  }
  if (r.kind === 'visual' || r.kind === 'app_logs') {
    // The cards below show it; here is the text the agent read.
    const text =
      r.kind === 'visual'
        ? r.screens.map((s) => `${s.key}  ${t(`visual.state.${s.state}`)}${s.regions.length ? `\n  ${s.regions.map((g) => g.elements.join(', ') || `${Math.round(g.rect.x)},${Math.round(g.rect.y)}`).join('\n  ')}` : ''}`).join('\n')
        : r.entries.map((e) => `${e.level}  ${e.method && e.url ? `${e.method} ${e.url}  ` : ''}${e.text}${e.source ? `\n  ${e.source}` : ''}`).join('\n');
    return (
      <>
        <pre className="scroll">{text || t('logs.none')}</pre>
        <div className="tool-f">
          <span className="grow" />
          {text && <CopyButton text={text} label={t('tool.copyResult')} />}
        </div>
      </>
    );
  }
  if (r.kind === 'ui_check') {
    const text = r.findings.map((f) => `${f.selector}  ${f.measure}\n  ${f.reason}`).join('\n');
    return (
      <>
        <pre className="scroll">{text || t('uicheck.none')}</pre>
        <div className="tool-f">
          <span className="trunc">{r.target ? targetLabel(r.target) : r.url}</span>
          <span className="grow" />
          {text && <CopyButton text={text} label={t('tool.copyResult')} />}
        </div>
      </>
    );
  }
  if (r.kind === 'serial' || r.kind === 'mqtt' || r.kind === 'simulator' || r.kind === 'capture') {
    // What the agent read, as it read it; the card under the row shows it for people.
    const text =
      r.kind === 'serial'
        ? r.lines.map((l) => `${l.dir === 'tx' ? '> ' : ''}${l.text}`).join('\n')
        : r.kind === 'mqtt'
          ? r.messages.map((m) => `${m.sent ? '> ' : ''}${m.topic}: ${m.payload}`).join('\n')
          : r.kind === 'simulator'
            ? r.output
            : r.shots.map((s) => s.path).join('\n');
    return (
      <>
        <pre className="scroll">{text || t('hw.empty')}</pre>
        <div className="tool-f">
          <span className="trunc">{r.kind === 'serial' ? r.note ?? r.port : r.kind === 'mqtt' ? r.note ?? r.broker : r.kind === 'simulator' ? r.title : r.camera}</span>
          <span className="grow" />
          {text && <CopyButton text={text} label={t('tool.copyResult')} />}
        </div>
      </>
    );
  }
  if (r.kind === 'images') {
    // Saved files with what made them; a grid of the pictures themselves comes with the image widget.
    return (
      <dl className="kv">
        {r.images.map((im) => [
          <dt key={`${im.path}t`} className="num">{t('tool.imageSize', { width: im.width, height: im.height })}</dt>,
          <dd key={`${im.path}d`}>{im.path} · {im.model}{im.cost_usd !== null && ` · ${fmtCost(im.cost_usd)}`}</dd>,
        ])}
      </dl>
    );
  }
  return (
    <>
      {call.view === 'mcp' && <pre className="scroll">{call.arguments}</pre>}
      <pre className={cx('scroll', call.is_error && 'del')}>{r.text}</pre>
      <div className="tool-f">
        <span>{call.is_error ? t('tool.sentBackAsError') : t('tool.lines', { count: lineCount(r.text) })}</span>
        <span className="grow" />
        <CopyButton text={r.text} label={t('tool.copyResult')} />
      </div>
    </>
  );
}

/** Size in bytes, kilobytes or megabytes. */
const fmtBytes = (n: number) => (n < 1024 ? t('file.bytes', { n }) : n < 1024 * 1024 ? t('file.kb', { n: fmtDecimal(n / 1024) }) : t('file.mb', { n: fmtDecimal(n / 1048576) }));

/** A file the agent read or wrote: its kind and size, a preview or the change, nothing of a secret. */
function FileCard({ r, onDiff }: { r: Extract<ToolResult, { kind: 'file' }>; onDiff: () => void }) {
  const lines = r.diff ? parseDiff(r.diff) : null;
  return (
    <>
      {r.secret ? (
        <p className="file-secret"><Icon name="lock" size="sm" />{t('file.secret')}</p>
      ) : lines ? (
        <div className="diff scroll"><DiffLines lines={lines.lines} /></div>
      ) : r.preview !== null ? (
        <pre className="scroll">{r.preview}</pre>
      ) : (
        <p className="file-secret"><Icon name="file" size="sm" />{t('file.binary')}</p>
      )}
      <div className="tool-f">
        <span className="trunc mono">{r.secret ? r.path : <button type="button" className="doc-link" onClick={() => openDocument(r.path)}>{r.path}</button>}</span>
        <span className="t3">{r.mime}</span>
        <span className="grow" />
        {lines && <button type="button" className="btn btn-ghost btn-sm" onClick={onDiff}>{t('tool.openDiff')}</button>}
        <CopyButton text={r.path} label={t('widget.copyPath')} />
      </div>
    </>
  );
}

/** A finished call that printed nothing: one line, nothing to open. */
const silent = (call: ToolCall) => {
  const r = call.result;
  if (!r || call.is_error || call.name === 'update_plan' || call.view === 'mcp') return false;
  if (r.kind === 'command') return !r.output.trim();
  return r.kind === 'text' && !r.text.trim();
};

const ToolRow = memo(function ToolRow({ call, widgets = true }: { call: ToolCall; widgets?: boolean }) {
  const [open, setOpen] = useState(false);
  const { cat, icon } = call.is_error ? { cat: 'k-bad', icon: 'alert' } : TOOL[call.view];
  const quiet = silent(call);
  const head = (
    <>
      <span className="tool-ic"><Icon name={icon} /></span>
      <span className="tool-k trunc">{call.labelKey ? t(call.labelKey) : call.label}</span>
      <span className="tool-t trunc">{call.name === 'update_plan' ? t('tool.updatePlan') : call.title}</span>
    </>
  );
  if (quiet) {
    const r = call.result!;
    return (
      <div className={cx('tool', cat)}>
        <div className="tool-h">
          {head}
          <span className="tool-m">
            {r.kind === 'command' && r.exit_code !== 0 && toolMeta(call)}
            <span>{t('tool.noOutput')}</span>
            <span className="i i-sm" />
          </span>
        </div>
      </div>
    );
  }
  return (
    <div className={cx('tool', cat, open && 'open')}>
      <button type="button" className="tool-h" aria-expanded={open} onClick={() => setOpen(!open)}>
        {head}
        <span className="tool-m">{toolMeta(call)}<Icon name="right" size="sm" className="chv" /></span>
      </button>
      {open && <div className="tool-b"><ToolBody call={call} /></div>}
      {widgets && <ToolWidgets call={call} />}
    </div>
  );
});

function ToolWidgets({ call }: { call: ToolCall }) {
  const sessionId = useApp((s) => s.activeId);
  const lastView = useLastAppView();
  return <>
      {!call.is_error && call.result?.kind === 'images' && <ImageGrid images={call.result.images} prompt={call.title} />}
      {!call.is_error && call.result?.kind === 'videos' && sessionId && <>
        {call.result.images.length > 0 && <ImageGrid images={call.result.images} prompt={call.title} />}
        {call.result.videos.map((video) => <VideoCard key={`${sessionId}:${video.path}`} video={video} sessionId={sessionId} />)}
      </>}
      {!call.is_error && call.view === 'screen' && call.result?.kind === 'browser' && <ShotCard r={call.result} action={call.title} />}
      {!call.is_error && call.result?.kind === 'app_view' && <AppShotCard r={call.result} badge={lastView === call.id ? <LogsBadge url={call.result.url} /> : null} />}
      {!call.is_error && call.result?.kind === 'ui_check' && <UiCheckCard r={call.result} />}
      {!call.is_error && call.result?.kind === 'serial' && <SerialCard r={call.result} />}
      {!call.is_error && call.result?.kind === 'capture' && <CaptureCard r={call.result} />}
      {!call.is_error && call.result?.kind === 'mqtt' && <MqttCard r={call.result} />}
      {call.result?.kind === 'simulator' && <SimulatorCard r={call.result} />}
      {!call.is_error && call.result?.kind === 'visual' && <VisualCard r={call.result} />}
      {!call.is_error && call.result?.kind === 'app_logs' && <AppLogsCard r={call.result} />}
      {!call.is_error && call.name === 'propose_decision' && call.result && <DecisionOffer text={call.title} />}
  </>;
}

/** The internal work is available on demand; its pictures and actionable cards stay visible. */
export function FeedActions({ items, pending = [] }: { items: ActionItem[]; pending?: SessionState['queued'] }) {
  const busy = useActive((s) => s.busy) ?? false;
  const calls = items.flatMap((item) => item.type === 'tools' ? item.calls : []);
  const count = calls.length + items.filter((item) => item.type === 'child_report' || (item.type === 'assistant' && item.reasoning)).length + pending.filter((input) => input.state !== 'delivered' && queuedChildReport(input)).length;
  const sum = actionSummary(calls);
  const working = busy && items.some((item) => item.type === 'assistant' ? item.streaming : item.type === 'tools' && item.calls.some((call) => !call.result));
  return <>
    <details className="disc feed-actions">
      <summary>
        <Icon name="right" size="sm" />{working && <Reins />}<span>{working && !count ? t('feed.thinking') : t('feed.actions', { count })}</span>
        {sum.read + sum.edited + sum.ran > 0 && (
          <span className="feed-actions-sum trunc">
            {[sum.read && t('feed.sumRead', { count: sum.read }), sum.edited && t('feed.sumEdited', { count: sum.edited }), sum.ran && t('feed.sumRan', { count: sum.ran })].filter(Boolean).join(' · ')}
          </span>
        )}
        {sum.failed > 0 && <span className="feed-actions-bad"><Icon name="alert" size="xs" />{t('feed.sumFailed', { count: sum.failed })}</span>}
      </summary>
      <div className="feed-actions-body">
        {items.map((item) => item.type === 'child_report' ? <ChildReportCard key={item.id} report={item.report} text={item.text} /> : item.type === 'tools' ? <div className="tools nest" key={item.id} data-calls={item.calls.map((call) => call.id).join(' ')}>{item.calls.map((call) => <ToolRow key={call.id} call={call} widgets={false} />)}</div> : item.reasoning ? <pre key={item.id}>{item.reasoning}</pre> : null)}
        <PendingChildReports reports={pending} />
      </div>
    </details>
    {calls.map((call) => <ToolWidgets key={call.id} call={call} />)}
    {[...new Map(items.flatMap((item) => item.type === 'child_report' ? [[item.report.child_session_id, item.report] as const] : [])).values()]
      .map((report) => <ThreadLine key={report.child_session_id} id={report.child_session_id} title={report.title} />)}
  </>;
}

/** A subsession wrote back: a line tied to the answer under it, which opens the subsession. */
function ThreadLine({ id, title }: { id: string; title: string }) {
  return (
    <button type="button" className="thread-line" onClick={() => void useApp.getState().open(id)}>
      <Icon name="chat" />
      <span className="trunc">{title}</span>
      <span aria-hidden="true">·</span>
      <span className="thread-new">{t('childReport.reply')}</span>
    </button>
  );
}

/** A decision the agent proposed for the project card: one click adds it. */
function DecisionOffer({ text }: { text: string }) {
  const project = useActive((s) => s.summary.project_path);
  const fail = useApp((s) => s.fail);
  const [added, setAdded] = useState(false);
  if (!text || !project) return null;
  return (
    <div className="decision" role="group" aria-label={t('card.decisionNote')}>
      <Icon name="list" size="sm" />
      <span className="grow">{text}</span>
      {added ? (
        <span className="xs add row gap-1"><Icon name="check" size="sm" />{t('card.decisionAdded')}</span>
      ) : (
        <button type="button" className="btn btn-secondary btn-sm" disabled={remoteClient} onClick={() => transport.request({ type: 'AddCardDecision', project_path: project, text }).then(() => setAdded(true), fail)}>
          <Icon name="plus" size="sm" />{t('card.addDecision')}
        </button>
      )}
    </div>
  );
}

const Tools = ({ item }: { item: Item<'tools'> }) => (
  <div className="tools nest">
    {item.calls.map((c) => <ToolRow key={c.id} call={c} />)}
  </div>
);

// ---------- Subagents ----------

const SUB_STATUS: Record<SubagentStatus, { mark: string; key: Key }> = {
  running: { mark: 'run', key: 'sub.status.running' },
  waiting: { mark: 'wait', key: 'sub.status.waiting' },
  paused: { mark: 'idle', key: 'sub.status.paused' },
  done: { mark: 'ok', key: 'sub.status.done' },
  failed: { mark: 'bad', key: 'sub.status.failed' },
  stopped: { mark: 'idle', key: 'sub.status.stopped' },
  moved: { mark: 'idle', key: 'sub.status.moved' },
  unknown: { mark: 'idle', key: 'sub.status.unknown' },
};

export const subStatusKey = (status: SubagentStatus) => SUB_STATUS[status].key;

/** Status of a subagent by shape and colour; the text goes next to it. */
export function SubStatus({ status }: { status: SubagentStatus }) {
  if (status === 'done') return <span className="st ok"><Icon name="check" /></span>;
  if (status === 'failed') return <span className="st bad"><Icon name="alert" /></span>;
  if (status === 'paused') return <span className="st pz"><Icon name="hourglass" /></span>;
  return <span className={cx('st', SUB_STATUS[status].mark)} />;
}

function SubagentRow({ a }: { a: Subagent }) {
  const { stopSubagent, messageSubagent, subagentToSession, loadSession } = useApp.getState();
  const [open, setOpen] = useState(false);
  // Its own feed is loaded once it is opened.
  useEffect(() => {
    if (open && !a.engineNative) loadSession(a.id);
  }, [open, a.id, a.engineNative, loadSession]);
  const [writing, setWriting] = useState<string | null>(null);
  const live = isLive(a.status);
  return (
    <div className={cx('sub-a', open && 'open')}>
      <div className="sub-h">
        {a.engineNative ? <div className="sub-main">
          <SubStatus status={a.status} />
          <span className="sub-name trunc">{a.name}</span>
          <span className="badge sq">{t('sub.engineNative')}</span>
          <span className="sub-act trunc">{(live && a.action) || t(SUB_STATUS[a.status].key)}</span>
          {!a.engineNative && <span className="sub-tok num">{t('spend.inOut', { in: fmtTokens(a.tokens_in), out: fmtTokens(a.tokens_out) })}</span>}
        </div> : <>
          <button type="button" className="sub-main" aria-expanded={open} onClick={() => setOpen(!open)}>
            <SubStatus status={a.status} />
            <span className="sub-name trunc">{a.name}</span>
            <span className="sub-model trunc">{t('sub.modelOn', { model: a.model, engine: a.engine })}</span>
            <span className="sub-act trunc">{(live && a.action) || t(SUB_STATUS[a.status].key)}</span>
            <span className="sub-tok num">{t('spend.inOut', { in: fmtTokens(a.tokens_in), out: fmtTokens(a.tokens_out) })}</span>
            <Icon name="right" size="sm" className="chv" />
          </button>
          <span className="sub-tools">
            <IconButton small label={t('sub.message')} icon="pencil" disabled={!live} onClick={() => setWriting(writing === null ? '' : null)} />
            <IconButton small label={t('sub.toSession')} icon="ext" disabled={a.subsession || a.status === 'moved'} onClick={() => subagentToSession(a.id)} />
            <IconButton small label={t('sub.stop')} icon="stop" disabled={!live} onClick={() => stopSubagent(a.id)} />
          </span>
        </>}
      </div>
      {writing !== null && (
        <div className="sub-write">
          <input
            className="input"
            autoFocus
            aria-label={t('sub.messageTo', { name: a.name })}
            placeholder={t('sub.messageTo', { name: a.name })}
            value={writing}
            onChange={(e) => setWriting(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && writing.trim()) {
                messageSubagent(a.id, writing.trim());
                setWriting(null);
              }
              if (e.key === 'Escape') setWriting(null);
            }}
          />
        </div>
      )}
      {open && (
        <div className="sub-feed">
          {a.feed.length === 0 && <span className="t3">{t('sub.noOutput')}</span>}
          {a.feed.map((line, i) => (
            <div key={i} className={cx('sub-line', line.kind)}>
              {line.kind === 'tool' && <Icon name="right" size="xs" />}
              <span>{line.text}</span>
            </div>
          ))}
        </div>
      )}
      {a.summary && !open && <div className="sub-sum">{a.summary}</div>}
    </div>
  );
}

function Subagents({ item }: { item: Item<'subagents'> }) {
  const agents = useChildren(null, item.callId);
  const running = agents.filter((a) => isLive(a.status)).length;
  if (!agents.length) return null;
  return (
    <div className="subs nest" role="group" aria-label={t('sub.group')}>
      <div className="subs-h">
        <span className="tool-ic k-plum"><Icon name="layers" /></span>
        <b>{t('sub.count', { count: agents.length })}</b>
        <span className="t3 xs">{running ? t('sub.running', { count: running }) : t('sub.allFinished')}</span>
      </div>
      {agents.map((a) => <SubagentRow key={a.id} a={a} />)}
    </div>
  );
}

// ---------- Tasks ----------

const Tasks = ({ item }: { item: Item<'tasks'> }) => {
  const done = item.steps.filter((s) => s.status === 'completed').length;
  return (
    <div className="tasks nest">
      <div className="tasks-h">
        <Icon name="list" size="sm" />
        <span>{t('tasks.progress', { done, count: item.steps.length })}</span>
        <div className="bar-p" role="progressbar" aria-valuenow={done} aria-valuemin={0} aria-valuemax={item.steps.length}>
          <i style={{ width: `${(done / Math.max(1, item.steps.length)) * 100}%` }} />
        </div>
      </div>
      {item.steps.map((s, i) => (
        <div key={i} className={cx('task', s.status === 'completed' && 'done', s.status === 'in_progress' && 'now')}>
          <StepMark status={s.status} />
          <span className="trunc">{s.content}</span>
          {s.status === 'in_progress' && <span className="end">{t('tasks.inProgress')}</span>}
        </div>
      ))}
    </div>
  );
};

// ---------- Permission ----------

const DECISION: Record<Decision, Key> = {
  allow_once: 'perm.decision.once',
  allow_always: 'perm.decision.always',
  modify: 'perm.decision.modified',
  deny: 'perm.decision.denied',
  stopped: 'perm.decision.stopped',
};

/** What the command would delete, as Henia counted it before asking. */
function Removal({ removal }: { removal: NonNullable<Item<'permission'>['request']['removal']> }) {
  return (
    <div className="perm-removal" role="note">
      {removal.targets.length > 0 && (
        <p className="xs">
          {t('perm.removal', { count: removal.files, size: fmtMemory(removal.bytes) })}
          {removal.unrecoverable > 0 && ` ${t('perm.removalLost', { count: removal.unrecoverable })}`}
        </p>
      )}
      {removal.history && <p className="xs warnc">{t('perm.removalHistory')}</p>}
      {removal.truncated && <p className="xs">{t('perm.removalAtLeast')}</p>}
      {removal.unknown && <p className="xs">{t('perm.removalUnknown')}</p>}
      {removal.links.map((l) => (
        <p key={l.path} className={cx('xs', l.followed && 'del')}>
          {t(l.followed ? 'perm.removalThrough' : 'perm.removalLinkOnly', { path: l.path, target: l.target })}
        </p>
      ))}
    </div>
  );
}

/**
 * `queue`: shown in the queue of what waits, away from its session. It says the same as in
 * the feed and answers once or not at all; what the queue may not allow leads to the session.
 */
export function Permission({ item, queue }: { item: Item<'permission'>; queue?: { args: string | undefined; layout: string; onOpen(): void; onAnswered(): void } }) {
  const resolvePermission = useApp((s) => s.resolvePermission);
  const [busy, setAnswering] = useState(false);
  const answering = !useSettled(queue?.layout) || busy;
  const inFlight = useRef(false);
  const pending = item.decision === null;
  const answered = queue?.onAnswered;
  // A subagent's request is answered in its own session.
  const resolve = useCallback(async (rid: string, d: Decision, cmd?: string) => {
    if (!pending || inFlight.current) return;
    inFlight.current = true;
    setAnswering(true);
    try {
      await resolvePermission(rid, d, cmd, item.owner);
      answered?.();
    } catch {
      // The store shows the error; the pending card remains available for retry.
    } finally {
      inFlight.current = false;
      setAnswering(false);
    }
  }, [resolvePermission, item.owner, pending, answered]);
  const [edited, setEdited] = useState<string | null>(null);
  const id = item.id;
  const r = item.request;
  const text = permissionText(r);
  const paths = r.kind === 'edit' || r.kind === 'read_outside' ? r.paths ?? [] : [];
  // A connector tool is shown with the arguments the call really carries, not only its name.
  const own = useActive((s) => (r.kind === 'tool' ? s.items.flatMap((it) => (it.type === 'tools' ? it.calls : [])).find((c) => c.id === r.call_id)?.arguments : undefined));
  const args = queue ? queue.args : own;
  const inPlace = !queue || simplePermission(r, args);
  const quiet = !!queue;
  const subject = args ? `${text.subject} ${args}` : paths.length === 1 ? paths[0] : text.subject;

  // Enter allows only when no text field or control has focus, so a
  // keystroke meant for the composer can never approve a command by accident.
  useEffect(() => {
    if (!pending || answering || quiet) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || e.repeat || e.ctrlKey || e.metaKey || e.altKey || e.shiftKey) return;
      const target = e.target as HTMLElement;
      const typing = target instanceof HTMLTextAreaElement || target instanceof HTMLInputElement || target.isContentEditable;
      const onControl = target.closest('button, a, summary, [role="menu"], [role="dialog"]') !== null;
      // The queue lies over the feed: a key meant for it answers nothing behind it.
      if (enterAllows(e.key, { typing, onControl, queueOpen: useAttention.getState().open })) {
        e.preventDefault();
        resolve(id, 'allow_once');
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [pending, answering, id, resolve, quiet]);

  if (!pending) {
    const denied = item.decision === 'deny' || item.decision === 'stopped';
    return (
      <div className="live">
        <Icon name={denied ? 'x' : 'check'} size="sm" className={denied ? 'del' : 'add'} />
        <span>{t((r.kind === 'secret' || r.kind === 'hardware') && item.decision === 'allow_always' ? 'perm.decision.session' : DECISION[item.decision!])}</span>
        <span className="chip mono trunc" title={paths.length > 1 ? paths.join('\n') : undefined}>{paths.length > 1 ? paths.join('\n') : paths[0] ?? text.subject}</span>
        {item.from && <span className="t3 trunc">{t('perm.from', { name: item.from })}</span>}
      </div>
    );
  }
  // The merge queue's question names an action, not a command line to run or edit.
  const merge = r.tool === 'merge_queue';
  const isCommand = r.kind === 'command' && !merge;
  const editable = isCommand;
  return (
    <div className="perm nest" role="group" aria-label={t('perm.needed')} aria-busy={answering}>
      <div className="perm-h">
        <Icon name="shield" />
        <b>{t('perm.needed')}</b>
        {item.from && <span className="badge sq wait trunc">{t('perm.from', { name: item.from })}</span>}
        <span className="t3 xs trunc">{t(text.title)}</span>
      </div>
      <div className="perm-b">
        {edited === null ? (
          paths.length > 1 ? <ul className="cmd path perm-paths">{paths.map((path, index) => <li key={index} dir="ltr">{path}</li>)}</ul>
            : <div className={cx('cmd', !isCommand && 'path', args && 'args')}>{subject}</div>
        ) : (
          <input
            className="input mono cmd-edit"
            aria-label={t('perm.command')}
            autoFocus
            value={edited}
            disabled={answering}
            onChange={(e) => setEdited(e.target.value)}
            onKeyDown={(e) => {
              if (inFlight.current) { e.preventDefault(); return; }
              if (e.key === 'Enter' && edited.trim()) resolve(id, 'modify', edited);
              if (e.key === 'Escape') {
                e.stopPropagation();
                setEdited(null);
              }
            }}
          />
        )}
        {r.title && <p className="perm-agent">{t('perm.agentSays', { text: r.title })}</p>}
        {r.paths_incomplete && <p className="xs">{t('perm.pathsIncomplete')}</p>}
        {r.removal && <Removal removal={r.removal} />}
        {r.kind === 'scope' && r.scope && (
          <p className="xs">{r.scope.outside ? t('perm.scopeOutside') : t('perm.scopeLines', { lines: r.scope.lines, used: r.scope.used, limit: r.scope.limit ?? 0 })}</p>
        )}
        {r.kind === 'secret' && r.secret && (
          <>
            <p className="perm-secret">
              <Icon name="key" size="sm" />
              <span>{t(r.tool === 'shell' ? 'perm.secretAsk' : 'perm.secretAskTool', { names: fmtList(r.secret.names) })}</span>
            </p>
            {r.secret.outside_scope && <p className="xs warnc">{t('perm.secretOutside')}</p>}
          </>
        )}
        <p className="xs">{r.kind === 'secret' ? t('perm.secretNote') : r.kind === 'hardware' ? t('perm.wantsHardware') : isCommand ? t('perm.wantsRun', { tool: r.tool }) : merge ? t('perm.wantsMerge') : r.kind === 'budget' ? t('perm.wantsBudget') : r.kind === 'promise' ? t('perm.wantsPromise') : r.kind === 'tool' ? t('perm.wantsTool', { tool: r.tool }) : r.kind === 'site' ? t('perm.wantsSite'): r.kind === 'internet' ? t(r.tool === 'web_search' ? 'perm.wantsSearch' : 'perm.wantsFetch') : t('perm.wantsEdit', { tool: r.tool })}</p>
      </div>
      <div className="perm-f">
        {!inPlace && <button type="button" className="btn btn-primary btn-sm" disabled={answering} onClick={queue?.onOpen}>{t('attention.decideThere')}</button>}
        {inPlace && <button
          type="button"
          className="btn btn-primary btn-sm"
          disabled={answering || (edited !== null && !edited.trim())}
          onClick={() => (edited === null ? resolve(id, 'allow_once') : resolve(id, 'modify', edited))}
        >
          {edited === null ? t('perm.allowOnce') : t('perm.runEdited')}{!queue && <kbd>{t('key.enter')}</kbd>}
        </button>}
        {text.always && !remoteClient && !queue && (
          <button type="button" className="btn btn-secondary btn-sm" disabled={answering} onClick={() => resolve(id, 'allow_always')}>
            {text.always.prefix ? t('perm.alwaysCommand', { prefix: text.always.prefix }) : r.kind === 'secret' || r.kind === 'hardware' ? t('perm.secretSession') : r.kind === 'scope' ? t('perm.widen') : r.kind === 'site' ? t('perm.alwaysSite'): r.kind === 'tool' || r.kind === 'internet' ? t('perm.alwaysTool', { tool: r.tool }) : t('perm.alwaysEdits')}
          </button>
        )}
        <button type="button" className="btn btn-ghost btn-sm" disabled={answering} onClick={() => resolve(id, 'deny')}>{r.kind === 'scope' ? t('perm.keepScope') : t('perm.deny')}{!queue && <kbd>{t('key.esc')}</kbd>}</button>
        <span className="grow" />
        {editable && !remoteClient && !queue && (
          <button type="button" className="btn btn-ghost btn-sm" disabled={answering} onClick={() => { if (!inFlight.current) setEdited(edited === null ? (r.command ?? '') : null); }}>
            <Icon name={edited === null ? 'pencil' : 'undo'} size="sm" />{edited === null ? t('perm.editCommand') : t('perm.cancelEdit')}
          </button>
        )}
      </div>
    </div>
  );
}

// ---------- Turn summary ----------

/** What the turn took, for the tooltip of its quiet line. */
function turnTip(item: Item<'turn'>): string {
  const u = item.usage;
  const known = item.usage_known !== false;
  return [
    `${item.reason === 'finished' ? t('turn.complete') : item.reason === 'stopped' ? t('turn.stopped') : t('turn.failed')} · ${fmtClock(item.at)}`,
    t('turn.tipDuration', { value: fmtDuration(item.duration_ms) }),
    known ? t('turn.tipTokens', { total: fmtTokens(u.prompt_tokens + u.completion_tokens), in: fmtTokens(u.prompt_tokens), out: fmtTokens(u.completion_tokens) }) : t('turn.tipTokensUnknown'),
    item.cost === null ? t('turn.tipNoCost') : t('turn.tipCost', { value: fmtCost(item.cost) }),
    t('turn.toolCalls', { count: item.tool_calls }),
    item.files > 0 ? `${t('turn.filesChanged', { count: item.files })}: +${item.added} -${item.removed}` : null,
  ]
    .filter(Boolean)
    .join('\n');
}

/** The end of a turn: one quiet line, its numbers in a tooltip on the time. */
function Turn({ item }: { item: Item<'turn'> }) {
  const setPanel = useApp((s) => s.setPanel);
  const [open, setOpen] = useState(false);
  const tip = turnTip(item);
  const line = (
    <div className={cx('turn-line', item.reason)}>
      {item.reason === 'stopped' && <span className="warnc"><Icon name="stop" size="xs" />{t('turn.stopped')}</span>}
      {item.reason === 'error' && <span className="del"><Icon name="alert" size="xs" />{t('turn.failed')}</span>}
      {item.evidence && <EvidenceButton e={item.evidence} open={open} onToggle={() => setOpen(!open)} />}
      <button type="button" className="turn-info" aria-label={tip} data-tip={tip}>
        <Icon name="info" size="xs" />
        <span className="num">{fmtClock(item.at)}</span>
      </button>
      {item.files > 0 && (
        <button type="button" className="turn-files" onClick={() => setPanel(true, 'changes')}>
          <Icon name="pencil" size="xs" />{t('turn.filesChanged', { count: item.files })}
          <span className="add num">+{item.added}</span>
          {item.removed > 0 && <span className="del num">-{item.removed}</span>}
        </button>
      )}
    </div>
  );
  if (!item.evidence || !open) return line;
  return <>{line}<EvidenceCard e={item.evidence} gate={item.gate} /></>;
}

// ---------- Errors ----------

const ERROR: Record<ErrorKind, { tone: 'warn' | 'bad'; icon: string; title: Key; settings: Key | null }> = {
  network: { tone: 'warn', icon: 'offline', title: 'error.network', settings: null },
  auth: { tone: 'bad', icon: 'key', title: 'error.auth', settings: 'error.updateKey' },
  balance: { tone: 'warn', icon: 'alert', title: 'error.balance', settings: 'error.openSettings' },
  rate: { tone: 'warn', icon: 'clock', title: 'error.rate', settings: null },
  other: { tone: 'bad', icon: 'alert', title: 'error.other', settings: 'error.openSettings' },
};

function ErrorCard({ item }: { item: Item<'error'> }) {
  const send = useApp((s) => s.send);
  const setView = useApp((s) => s.setView);
  // A session on a CLI agent: its problems are the engine's, never an API provider's.
  const agentId = useActive((s) => s.summary.engine.agent_id);
  const agentName = useActive((s) => s.summary.engine.agent_name) ?? agentId;
  const busy = useActive((s) => s.busy || ['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance'].includes(s.summary.state));
  const e = ERROR[item.kind];
  const retry = <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => {
    const st = useApp.getState();
    const session = st.activeId ? st.sessions[st.activeId] : undefined;
    if (session && !session.busy && !['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance'].includes(session.summary.state)) void send(t('error.continueMessage'));
  }}><Icon name="refresh" size="sm" />{t('error.retry')}</button>;
  if (agentId && agentName && isSignInError(item.message)) {
    return (
      <div className="alert nest bad" role="alert">
        <Icon name="key" />
        <div className="grow">
          <b>{t('error.agentSignIn', { name: agentName })}</b>
          <p>{t('error.agentSignInText', { name: agentName })}</p>
          <p className="xs t3 mono">{item.message}</p>
          <div className="acts">
            <button type="button" className="btn btn-primary btn-sm" onClick={() => void startSignIn({ id: agentId, name: agentName })}><Icon name="key" size="sm" />{t('signin.button', { name: agentName })}</button>
            {retry}
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setView('engines')}>{t('error.openEngines')}</button>
          </div>
        </div>
      </div>
    );
  }
  return (
    <div className={cx('alert nest', e.tone)} role="alert">
      <Icon name={e.icon} />
      <div className="grow">
        <b>{t(e.title)}</b>
        <p>{coreText(item.message)}</p>
        <div className="acts">
          {retry}
          {e.settings && <button type="button" className="btn btn-ghost btn-sm" onClick={() => setView(agentId ? 'engines' : 'providers')}>{t(agentId ? 'error.openEngines' : e.settings)}</button>}
        </div>
      </div>
    </div>
  );
}

function WarningCard({ item }: { item: Item<'warning'> }) {
  return (
    <div className="alert nest warn" role="note">
      <Icon name="alert" />
      <div className="grow">
        <b>{t('warning.conversationReset')}</b>
        <p>{t('warning.conversationResetText', { name: item.agentName })}</p>
      </div>
    </div>
  );
}

// ---------- History compaction ----------

/** Where the history going to the model was summarized, with the summary to read. */
function Compacted({ item }: { item: Item<'compacted'> }) {
  const c = item.compaction;
  const [open, setOpen] = useState(false);
  return (
    <div className="compacted" role="note">
      <button type="button" className="live compacted-h" aria-expanded={open} aria-label={open ? t('feed.hideSummary') : t('feed.showSummary')} onClick={() => setOpen(!open)}>
        <Icon name="layers" size="sm" />
        <span className="trunc">{t('feed.compacted', { count: c.compacted_messages })}</span>
        <Icon name={open ? 'down' : 'right'} size="xs" />
      </button>
      {open && (
        <div className="compacted-b">
          <Markdown text={c.summary} />
          <p className="xs t3">
            {c.auto ? t('feed.compactedAuto') : t('feed.compactedManual')} · {t('feed.compactedTokens', { before: fmtTokens(c.tokens_before), after: fmtTokens(c.tokens_after) })}
            {c.model ? ` · ${t('feed.compactedBy', { model: c.model })}` : ''}. {t('feed.compactedKept')}
          </p>
        </div>
      )}
    </div>
  );
}

// ---------- Hooks ----------

/** A hook of the project ran: one quiet line, the output when opened. */
function HookLine({ item }: { item: Item<'hook'> }) {
  const [open, setOpen] = useState(false);
  const status = item.blocked ? t('feed.hookBlocked') : item.timed_out ? t('feed.hookTimedOut') : item.ok ? t('feed.hookPassed') : t('feed.hookFailed');
  return (
    <div className="hookline" role="note">
      <button type="button" className="live" aria-expanded={open} disabled={!item.output} onClick={() => setOpen(!open)}>
        <Icon name={item.ok ? 'check' : item.blocked ? 'shield' : 'alert'} size="sm" className={item.ok ? 'add' : 'del'} />
        <span className="trunc">{t('feed.hook', { event: t(`hooks.event.${item.event}`), command: item.command })}</span>
        <span className={cx('xs', item.ok ? 't3' : 'del')}>{status}</span>
        {item.output && <Icon name={open ? 'down' : 'right'} size="xs" />}
      </button>
      {open && <pre className="hookline-b mono">{item.output}</pre>}
    </div>
  );
}

// ---------- A local app ----------

/** Opens a URL in the built-in browser, starting it if it is off. */
async function openInBrowser(url: string) {
  const app = useApp.getState();
  app.setPanel(true, 'browser');
  try {
    const { browser } = await transport.request({ type: 'GetBrowser' });
    if (!browser.executable) return;
    if (!browser.running) await transport.request({ type: 'StartBrowser' });
    await transport.request({ type: 'BrowserInput', input: { type: 'navigate', url } });
  } catch (error) {
    app.fail(error);
  }
}

/** A dev server the agent started: one quiet card that opens it in the Browser tab. On the
 *  phone `localhost` is the phone itself, so there the card only tells. */
function AppCard({ item }: { item: Item<'app'> }) {
  const live = item.running && !remoteClient;
  const body = (
    <>
      <span className="appcard-t">
        <b>{t(item.running ? 'app.running' : 'app.stopped')}</b>
        {item.running && <span>{t('app.open')}</span>}
        <span className="mono trunc">{item.url}</span>
      </span>
      <Mark />
    </>
  );
  if (!live) return <div className={cx('card appcard', !item.running && 'off')} role="note">{body}</div>;
  return (
    <div className="appcard-box">
      <button type="button" className="card appcard" aria-label={`${t('app.running')}. ${t('app.open')}: ${item.url}`} onClick={() => void openInBrowser(item.url)}>
        {body}
      </button>
      <LogsBadge url={item.url} />
    </div>
  );
}

// ---------- wait_for ----------

const baseName = (path: string | null | undefined) => fileName(path ?? '');

function conditionText(c: WaitCondition): string {
  switch (c.kind) {
    case 'port': {
      const port = c.host && c.host !== '127.0.0.1' && c.host !== 'localhost' ? `${c.host}:${c.port}` : String(c.port);
      return t(c.open ? 'wait.portOpen' : 'wait.portClosed', { port });
    }
    case 'output':
      return c.process_id != null ? t('wait.outputProcess', { pattern: c.pattern, pid: String(c.process_id) }) : t('wait.outputFile', { pattern: c.pattern, file: baseName(c.path) });
    case 'file':
      return t(c.change === 'changed' ? 'wait.fileChanged' : c.change === 'appears' ? 'wait.fileAppears' : 'wait.fileDisappears', { file: baseName(c.path) });
    case 'process_exit':
      return t('wait.exit', { pid: String(c.process_id) });
    case 'http':
      return c.status != null ? t('wait.http', { url: c.url, status: String(c.status) }) : t('wait.httpOk', { url: c.url });
    case 'github_run':
      return t('wait.githubRun', { id: c.run_id });
    case 'pr_checks':
      return t('wait.prChecks', { pr: /^\d+$/.test(c.pr) ? `#${c.pr}` : c.pr });
    case 'serial':
      return t('wait.serial', { pattern: c.pattern, port: c.port });
    case 'mqtt':
      return c.topic ? t('wait.mqttTopic', { pattern: c.pattern, topic: c.topic }) : t('wait.mqtt', { pattern: c.pattern });
  }
}

/** What a wait waits for, in a phrase: "port 5173 open and a line ... from process 812". */
export function waitWhat(w: WaitInfo): string {
  return fmtList(w.conditions.map(conditionText), w.all);
}

/** "0:42", "1:05:09": the time a wait has run. */
function waitClock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, '0');
  return s >= 3600 ? `${Math.floor(s / 3600)}:${pad(Math.floor(s / 60) % 60)}:${pad(s % 60)}` : `${Math.floor(s / 60)}:${pad(s % 60)}`;
}

/** One quiet live line while the turn sleeps on a condition, with a way to stop waiting. */
function WaitLine({ item }: { item: Item<'wait'> }) {
  const now = useNow();
  const session = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const w = item.wait;
  if (!w) {
    if (!item.error) return <div className="live wait-line"><span className="spin" /></div>;
    return (
      <div className="live wait-line cut" role="note">
        <Icon name="alert" size="sm" />
        <span className="trunc">{t('wait.failed', { what: item.error })}</span>
      </div>
    );
  }
  const what = waitWhat(w);
  if (w.state === 'waiting') {
    const tip = t('wait.tip', { clock: fmtClock(w.started_at + w.timeout_ms) });
    const cancel = () => session && transport.request({ type: 'CancelToolWait', session_id: session, wait_id: w.id }).catch(fail);
    return (
      <div className="live wait-line" role="status">
        <Icon name="hourglass" size="sm" className="wait-ic" />
        <span className="trunc" data-tip={tip}>{t(w.background ? 'wait.background' : 'wait.waiting', { what })}</span>
        <span className="t3 num wait-clock">· {waitClock(now - w.started_at)}</span>
        <button type="button" className="btn btn-ghost btn-sm wait-cancel" aria-label={t('wait.cancelLabel', { what })} onClick={cancel}>{t('wait.cancel')}</button>
      </div>
    );
  }
  const span = fmtSpan((w.ended_at ?? now) - w.started_at);
  const icon = w.state === 'met' ? 'check' : w.state === 'cancelled' ? 'stop' : w.state === 'failed' ? 'alert' : 'hourglass';
  const text =
    w.state === 'met' ? t('wait.met', { span, what }) : w.state === 'timed_out' ? t('wait.timedOut', { span, what }) : w.state === 'cancelled' ? t('wait.cancelled', { span }) : t('wait.failed', { what: w.outcome ?? what });
  return (
    <div className={cx('live wait-line', w.state !== 'met' && 'cut')} role="note">
      <Icon name={icon} size="sm" className={w.state === 'met' ? 'add' : w.state === 'failed' ? 'del' : undefined} />
      <span className="trunc" data-tip={w.outcome ?? undefined}>{text}</span>
    </div>
  );
}

// ---------- One feed item ----------

export const FeedItemView = memo(function FeedItemView({ item }: { item: FeedItem }) {
  switch (item.type) {
    case 'user':
      return <User item={item} />;
    case 'child_report':
      return <FeedActions items={[item]} />;
    case 'assistant':
      return <Assistant item={item} />;
    case 'tools':
      return <Tools item={item} />;
    case 'subagents':
      return <Subagents item={item} />;
    case 'tasks':
      return <Tasks item={item} />;
    case 'permission':
      return <Permission item={item} />;
    case 'turn':
      return <Turn item={item} />;
    case 'error':
      return <ErrorCard item={item} />;
    case 'warning':
      return <WarningCard item={item} />;
    case 'notice':
      return <div className="live"><Icon name="info" size="sm" /><span>{t('feed.trimmed', { count: item.count })}</span></div>;
    case 'pause':
      return <Pause item={item} />;
    case 'compacted':
      return <Compacted item={item} />;
    case 'hook':
      return <HookLine item={item} />;
    case 'gate':
      return <GateLine item={item} />;
    case 'handoff':
      return <HandoffLine item={item} />;
    case 'budget':
      return (
        <div className="live bud-notice" role="note">
          <Icon name={item.notice.kind === 'limit_near' ? 'hourglass' : 'wallet'} size="sm" />
          <span className="trunc">{budgetNoticeText(item.notice)}</span>
        </div>
      );
    case 'review':
      return <ReviewBlock item={item} />;
    case 'app':
      return <AppCard item={item} />;
    case 'wait':
      return <WaitLine item={item} />;
  }
});
