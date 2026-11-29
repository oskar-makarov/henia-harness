import { lazy, Suspense, useEffect, useMemo, useState } from 'react';
import type { DiffLine } from '../protocol/tools';
import type { FileChange } from '../state/reducer';
import { useActive, useApp, type PanelTab } from '../state/store';
import { t, type Key } from '../i18n';
import { cx, fmtTokens } from '../lib/format';
import { isLive } from '../state/view';
import { DiffLines, StepMark, SubStatus, subStatusKey, TermText } from './blocks';
import { SchedulesPane } from './Schedules';
import { useChildren } from '../state/children';
import { Icon, IconButton, Menu } from './ui';
import { BrowserPane } from './BrowserPane';
import { PreviewPane } from './PreviewPane';
import { FilesPane } from './FilesPane';
import { panelTabAvailable } from '../lib/availability';
import { SerialPane } from './Hardware';
import { explorerAvailable } from '../lib/explorer';
import { remoteClient } from '../transport';
import { terminalsAvailable, useTerminals } from '../lib/terminals';
import { loadWorkspace } from '../lib/workspace';
import { BoardPane, useBoard } from './Quality';
import { collectArtifacts, usePreview } from '../lib/artifacts';

type Group = 'work' | 'result' | 'tools';
const GROUPS: { id: Group; label: Key }[] = [
  { id: 'work', label: 'panel.groupWork' },
  { id: 'result', label: 'panel.groupResult' },
  { id: 'tools', label: 'panel.groupTools' },
];

const TABS: { id: PanelTab; label: Key; icon: string; group: Group }[] = [
  { id: 'plan', label: 'panel.plan', icon: 'list', group: 'work' },
  { id: 'agents', label: 'panel.agents', icon: 'users', group: 'work' },
  { id: 'board', label: 'panel.board', icon: 'board', group: 'work' },
  { id: 'schedules', label: 'panel.schedules', icon: 'clock', group: 'work' },
  { id: 'changes', label: 'panel.changes', icon: 'diff', group: 'result' },
  { id: 'files', label: 'panel.files', icon: 'folder', group: 'result' },
  { id: 'preview', label: 'panel.preview', icon: 'eye', group: 'result' },
  { id: 'browser', label: 'panel.browser', icon: 'globe', group: 'tools' },
  { id: 'terminal', label: 'panel.terminal', icon: 'term', group: 'tools' },
  { id: 'serial', label: 'panel.serial', icon: 'zap', group: 'tools' },
];

/** Places the user goes to rather than results of the work: in the bar even when empty. */
const ALWAYS = new Set<PanelTab>(['files', 'browser', 'terminal']);

// Tabs kept in the bar when they have nothing in them. The rest wait in the "more" menu.
const PINS_KEY = 'henia.panelPins';
function readPins(): PanelTab[] {
  try {
    const saved = JSON.parse(globalThis.localStorage?.getItem(PINS_KEY) ?? '[]') as unknown;
    return Array.isArray(saved) ? saved.filter((x): x is PanelTab => TABS.some((tb) => tb.id === x)) : [];
  } catch {
    return [];
  }
}
function writePins(pins: PanelTab[]) {
  try {
    globalThis.localStorage?.setItem(PINS_KEY, JSON.stringify(pins));
  } catch {
    // Storage off: the pins last until the window closes.
  }
}

function Empty({ icon, title, text }: { icon: string; title: Key; text: Key }) {
  return (
    <div className="rp-empty">
      <div className="empty nest">
        <span className="ic"><Icon name={icon} /></span>
        <b>{t(title)}</b>
        <p>{t(text)}</p>
      </div>
    </div>
  );
}

function PlanPane() {
  const plan = useActive((s) => s.plan) ?? [];
  if (!plan.length) return <Empty icon="list" title="plan.empty" text="plan.emptyText" />;
  const done = plan.filter((s) => s.status === 'completed').length;
  const current = plan.find((s) => s.status === 'in_progress') ?? plan[plan.length - 1];
  return (
    <>
      <div className="bigstat">
        <b>{done}<i>/{plan.length}</i></b>
        <div className="grow">
          <div className="med t1 trunc">{current.content}</div>
          <div className="segs" style={{ gridTemplateColumns: `repeat(${plan.length}, minmax(0, 1fr))` }} role="progressbar" aria-valuenow={done} aria-valuemin={0} aria-valuemax={plan.length}>
            {plan.map((s, i) => <i key={i} className={cx(s.status === 'completed' && 'on', s.status === 'in_progress' && 'now')} />)}
          </div>
        </div>
      </div>
      <div className="plan">
        {plan.map((s, i) => (
          <div key={i} className={cx('plan-s', s.status === 'completed' ? 'done' : s.status === 'in_progress' ? 'now' : 'todo')}>
            <StepMark status={s.status} />
            <b>{s.content}</b>
          </div>
        ))}
      </div>
      <div className="rp-foot"><span className="xs t3">{t('plan.byAgent')}</span></div>
    </>
  );
}

/** Pairs deleted and added lines side by side. Both columns get the same number of rows. */
function splitSides(lines: DiffLine[]): [DiffLine[], DiffLine[]] {
  const left: DiffLine[] = [];
  const right: DiffLine[] = [];
  const blank: DiffLine = { t: 'x', text: '' };
  let i = 0;
  while (i < lines.length) {
    const l = lines[i];
    if (l.t === 'h' || l.t === 'x') {
      left.push(l.t === 'x' ? { ...l, new: l.old } : l);
      right.push(l);
      i++;
      continue;
    }
    const dels: DiffLine[] = [];
    const adds: DiffLine[] = [];
    while (lines[i]?.t === 'd') dels.push(lines[i++]);
    while (lines[i]?.t === 'a') adds.push(lines[i++]);
    for (let k = 0; k < Math.max(dels.length, adds.length); k++) {
      left.push(dels[k] ?? blank);
      right.push(adds[k] ?? blank);
    }
  }
  return [left, right];
}

function FileDiff({ file, split }: { file: FileChange; split: boolean }) {
  const sides = useMemo(() => (split ? splitSides(file.lines) : null), [file.lines, split]);
  if (!sides) return <div className="diff sunk scroll"><DiffLines lines={file.lines} /></div>;
  return (
    <div className="sunk split-diff">
      <div className="diff scroll" aria-label={t('changes.before')}><DiffLines lines={sides[0]} /></div>
      <div className="diff scroll" aria-label={t('changes.after')}><DiffLines lines={sides[1]} /></div>
    </div>
  );
}

function ChangesPane({ split, setSplit }: { split: boolean; setSplit: (v: boolean) => void }) {
  const changes = useActive((s) => s.changes) ?? [];
  const selected = useApp((s) => s.changesFile);
  const setPanel = useApp((s) => s.setPanel);
  if (!changes.length) return <Empty icon="diff" title="changes.empty" text="changes.emptyText" />;
  const file = changes.find((c) => c.path === selected) ?? changes[0];
  const added = changes.reduce((n, c) => n + c.added, 0);
  const removed = changes.reduce((n, c) => n + c.removed, 0);
  return (
    <>
      <div className="rp-sum">
        <span>{t('changes.files', { count: changes.length })}</span>
        <span className="add num">+{added}</span>
        <span className="del num">-{removed}</span>
        <span className="grow" />
        <div className="seg" role="group" aria-label={t('changes.layout')}>
          <button type="button" className={cx(!split && 'on')} aria-pressed={!split} onClick={() => setSplit(false)}>{t('changes.unified')}</button>
          <button type="button" className={cx(split && 'on')} aria-pressed={split} onClick={() => setSplit(true)}>{t('changes.split')}</button>
        </div>
      </div>
      <div className="rp-files">
        {changes.map((c) => {
          const cut = Math.max(c.path.lastIndexOf('/'), c.path.lastIndexOf('\\')) + 1;
          return (
            <button key={c.path} type="button" className={cx('frow', c === file && 'on')} aria-current={c === file || undefined} onClick={() => setPanel(true, 'changes', c.path)}>
              <span className={cx('fst', c.created ? 'add' : 'accc')} aria-label={c.created ? t('changes.added') : t('changes.modified')}>{c.created ? t('changes.addedShort') : t('changes.modifiedShort')}</span>
              <span className="trunc"><span className="dir">{c.path.slice(0, cut)}</span>{c.path.slice(cut)}</span>
              <span className="cnt"><span className="add">+{c.added}</span>{c.removed > 0 && <span className="del">-{c.removed}</span>}</span>
            </button>
          );
        })}
      </div>
      <FileDiff file={file} split={split} />
    </>
  );
}

/** Every subagent of the session, newest group first: status, action, tokens. */
function AgentsPane() {
  const activeId = useApp((s) => s.activeId);
  const agents = useChildren(activeId, null).reverse();
  if (!agents.length) return <Empty icon="users" title="agents.empty" text="agents.emptyText" />;
  const live = agents.filter((a) => isLive(a.status)).length;
  return (
    <>
      <div className="rp-sum"><span>{t('agents.summary', { count: agents.length, live })}</span></div>
      <div className="rp-files agents">
        {agents.map((a) => (
          <div key={a.id} className="arow">
            <SubStatus status={a.status} />
            <span className="grow">
              <span className="row gap-1"><span className="med trunc">{a.name}</span>{a.engineNative && <span className="badge sq">{t('sub.engineNative')}</span>}</span>
              <small className="trunc">{(isLive(a.status) && a.action) || t(subStatusKey(a.status))}</small>
            </span>
            {!a.engineNative && <span className="xs t3 num">{fmtTokens(a.tokens_in + a.tokens_out)}</span>}
          </div>
        ))}
      </div>
    </>
  );
}

/** The agent's commands as they ran: read only. */
function AgentRuns() {
  const items = useActive((s) => s.items) ?? [];
  // Commands that ran: refused ones come back as an error text, not as command output.
  const runs = items.flatMap((i) => (i.type === 'tools' ? i.calls.filter((c) => c.view === 'run' && c.result?.kind !== 'text') : []));
  if (!runs.length) return <Empty icon="term" title="terminal.empty" text="terminal.emptyText" />;
  return (
    <div className="term sunk scroll" role="log" aria-label={t('terminal.output')}>
      {runs.map((c) => {
        const out = c.result?.kind === 'command' ? c.result.output : c.output;
        return (
          <div key={c.id}>
            <span className="p">$</span> <span className="w">{c.title}</span>{'\n'}
            <TermText text={out} ok="o" />
            {c.result ? '\n\n' : <span className="caret" />}
          </div>
        );
      })}
    </div>
  );
}

const UserTerminal = lazy(() => import('./UserTerminal').then((m) => ({ default: m.UserTerminal })));
let reopened = false;

/** Tabs: the agent's commands, read only, then the user's own shells. */
function TerminalPane() {
  const project = useApp((s) => s.projectPath);
  const { tabs, active, open, select } = useTerminals();
  // Shells that were open before a restart open again, fresh, in the same folders.
  useEffect(() => {
    if (reopened || !terminalsAvailable) return;
    reopened = true;
    if (useTerminals.getState().tabs.length) return;
    for (const [cwd, count] of Object.entries(loadWorkspace().terminals)) for (let i = 0; i < count; i++) open(cwd);
  }, [open]);
  const tab = tabs.find((x) => x.key === active);
  return (
    <>
      <div className="term-tabs" role="tablist" aria-label={t('panel.terminal')}>
        <button type="button" role="tab" aria-selected={!tab} className={cx('chip term-tab', !tab && 'on')} onClick={() => select('agent')}>
          <Icon name="term" />{t('terminal.agent')}
        </button>
        {tabs.map((x) => (
          <span key={x.key} className={cx('chip term-tab', x.key === active && 'on')}>
            <button type="button" role="tab" aria-selected={x.key === active} className="term-tab-b" data-tip={x.cwd} onClick={() => select(x.key)}>{t('term.tab', { n: x.n })}</button>
            <button type="button" className="xbtn" aria-label={t('term.close', { n: x.n })} onClick={() => void import('./UserTerminal').then((m) => m.closeTerminalTab(x.key))}><Icon name="x" /></button>
          </span>
        ))}
        {terminalsAvailable && project && <IconButton small label={t('term.new', { key: t('key.terminal') })} icon="plus" onClick={() => open(project)} />}
        <span className="grow" />
        {!tab && <span className="xs t3">{t('terminal.viewOnly')}</span>}
      </div>
      {tab ? (
        <Suspense fallback={null}>
          <UserTerminal key={tab.key} tabKey={tab.key} cwd={tab.cwd} />
        </Suspense>
      ) : (
        <AgentRuns />
      )}
    </>
  );
}

const MIN_PANEL = 300;

/** The left edge of the panel: drag it, or use the arrow keys, to change the width; a double click resets it. */
function PanelGrip() {
  const width = useApp((s) => s.panelWidth);
  const setWidth = useApp((s) => s.setPanelWidth);
  const clamp = (w: number) => Math.round(Math.min(Math.max(w, MIN_PANEL), innerWidth * 0.6));
  const current = () => width ?? document.querySelector('.rp')?.getBoundingClientRect().width ?? MIN_PANEL;
  return (
    <div
      className="rp-grip"
      role="separator"
      aria-orientation="vertical"
      aria-label={t('panel.resize')}
      aria-valuenow={Math.round(current())}
      aria-valuemin={MIN_PANEL}
      tabIndex={0}
      onDoubleClick={() => setWidth(null)}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
          e.preventDefault();
          setWidth(clamp(current() + (e.key === 'ArrowLeft' ? 24 : -24)));
        }
        if (e.key === 'Home') setWidth(null);
      }}
      onPointerDown={(e) => {
        const grip = e.currentTarget;
        grip.setPointerCapture(e.pointerId);
        const right = (grip.parentElement?.getBoundingClientRect().right ?? innerWidth);
        const move = (m: PointerEvent) => setWidth(clamp(right - m.clientX));
        const up = () => {
          grip.removeEventListener('pointermove', move);
          grip.removeEventListener('pointerup', up);
        };
        grip.addEventListener('pointermove', move);
        grip.addEventListener('pointerup', up);
      }}
    />
  );
}

export function ContextPanel() {
  const activeId = useApp((s) => s.activeId);
  const tab = useApp((s) => s.panelTab);
  const setPanel = useApp((s) => s.setPanel);
  const count = useActive((s) => s.changes.length) ?? 0;
  const steps = useActive((s) => s.plan.length) ?? 0;
  const items = useActive((s) => s.items);
  const agents = useApp((s) => s.summaries.filter((x) => x.parent_id === s.activeId && x.kind === 'subagent').length);
  const live = useApp((s) => s.summaries.filter((x) => x.parent_id === s.activeId && x.kind === 'subagent' && (x.state === 'running' || x.state === 'waiting_for_user')).length);
  const scheduled = useApp((s) => s.schedules.filter((x) => x.session_id === s.activeId).length);
  const project = useActive((s) => s.summary.project_path);
  const [board] = useBoard(remoteClient ? null : project);
  const claims = board?.claims.length ?? 0;
  const posts = board?.posts.length ?? 0;
  const { document: shownDocument } = usePreview();
  const previews = useMemo(() => collectArtifacts(items ?? []).length, [items]);
  const [pins, setPins] = useState(readPins);
  const [split, setSplit] = useState(false);
  const [browserExpanded, setBrowserExpanded] = useState(false);
  useEffect(() => {
    if (!browserExpanded || tab !== 'browser') return;
    const escape = (event: KeyboardEvent) => { if (event.key === 'Escape') setBrowserExpanded(false); };
    document.addEventListener('keydown', escape);
    return () => document.removeEventListener('keydown', escape);
  }, [browserExpanded, tab]);

  /** A count on the tab, and whether the tab has anything in it at all. */
  const badge: Partial<Record<PanelTab, number>> = { changes: count, agents: live, schedules: scheduled, board: claims };
  const filled: Partial<Record<PanelTab, boolean>> = {
    plan: steps > 0,
    agents: agents > 0,
    board: claims + posts > 0,
    schedules: scheduled > 0,
    changes: count > 0,
    preview: previews > 0 || shownDocument?.sessionId === activeId,
  };
  const available = TABS.filter((tb) => panelTabAvailable(tb.id) && (tb.id !== 'files' || explorerAvailable));
  const inBar = (id: PanelTab) => id === tab || ALWAYS.has(id) || !!filled[id] || pins.includes(id);
  const groups = GROUPS.map((g) => ({ ...g, tabs: available.filter((tb) => tb.group === g.id) })).filter((g) => g.tabs.length);
  const shown = groups.map((g) => ({ ...g, tabs: g.tabs.filter((tb) => inBar(tb.id)) })).filter((g) => g.tabs.length);
  const togglePin = (id: PanelTab) => {
    const next = pins.includes(id) ? pins.filter((x) => x !== id) : [...pins, id];
    setPins(next);
    writePins(next);
  };
  const current = TABS.find((x) => x.id === tab) ?? TABS[0];

  return (
    <aside className={cx('rp island nest', tab === 'browser' && browserExpanded && 'bp-expanded', ((tab === 'changes' && split) || tab === 'preview') && 'wide')} aria-label={t('panel.label')}>
      <PanelGrip />
      <div className="rp-head">
        <div className="tabs" role="tablist">
          {shown.map((g, gi) => (
            <span key={g.id} className="tab-group" role="presentation">
              {gi > 0 && <span className="tab-sep" aria-hidden="true" />}
              {g.tabs.map((tb) => (
                <button key={tb.id} type="button" role="tab" aria-selected={tab === tb.id} className={cx('tab', tab === tb.id && 'on')} aria-label={t(tb.label)} data-tip={t(tb.label)} onClick={() => setPanel(true, tb.id)}>
                  <Icon name={tb.icon} size="sm" /><span className="tab-l">{t(tb.label)}</span>
                  {!!badge[tb.id] && <span className="cnt">{badge[tb.id]}</span>}
                </button>
              ))}
            </span>
          ))}
        </div>
        <Menu
          className="tab-menu"
          focus=".mi.is-sel"
          trigger={(p) => (
            <button type="button" className="btn btn-ghost btn-icon btn-sm tab-more" aria-label={t('panel.more')} data-tip={t('panel.more')} {...p}>
              <Icon name="dots" size="sm" />
            </button>
          )}
        >
          {(close) => groups.map((g) => (
            <div key={g.id} role="group" aria-label={t(g.label)}>
              <div className="mh caps">{t(g.label)}</div>
              {g.tabs.map((tb) => {
                const pinned = pins.includes(tb.id);
                const pinLabel = t(pinned ? 'panel.unpin' : 'panel.pin', { tab: t(tb.label) });
                return (
                  <div key={tb.id} className="row tab-option">
                    <button type="button" role="menuitemradio" aria-checked={tab === tb.id} className={cx('mi grow', tab === tb.id && 'is-sel')} onClick={() => { setPanel(true, tb.id); close(); }}>
                      <Icon name={tb.icon} size="sm" />
                      <span className="trunc">{t(tb.label)}</span>
                      {badge[tb.id] ? <span className="end num">{badge[tb.id]}</span> : !ALWAYS.has(tb.id) && !filled[tb.id] && <span className="end xs t3">{t('panel.nothingYet')}</span>}
                    </button>
                    {!ALWAYS.has(tb.id) && (
                      <button type="button" className={cx('xbtn', pinned && 'on')} aria-pressed={pinned} aria-label={pinLabel} data-tip={pinLabel} onClick={() => togglePin(tb.id)}>
                        <Icon name="star" size="sm" />
                      </button>
                    )}
                  </div>
                );
              })}
            </div>
          ))}
        </Menu>
        <IconButton small label={t('panel.close')} icon="x" onClick={() => setPanel(false)} />
      </div>
      <div className="rp-body">
        <div className="rp-pane on scroll" role="tabpanel" aria-label={t(current.label)}>
          {tab === 'plan' && <PlanPane />}
          {tab === 'changes' && <ChangesPane split={split} setSplit={setSplit} />}
          {tab === 'agents' && <AgentsPane />}
          {tab === 'board' && <BoardPane />}
          {tab === 'schedules' && <SchedulesPane />}
          {tab === 'terminal' && <TerminalPane />}
          {tab === 'browser' && <BrowserPane key={activeId} expanded={browserExpanded} onExpand={() => setBrowserExpanded((v) => !v)} />}
          {tab === 'preview' && <PreviewPane key={activeId} />}
          {tab === 'serial' && <SerialPane />}
          {tab === 'files' && explorerAvailable && <FilesPane />}
        </div>
      </div>
    </aside>
  );
}
