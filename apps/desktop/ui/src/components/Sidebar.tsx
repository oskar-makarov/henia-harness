import { memo, useEffect, useId, useState, type ReactNode } from 'react';
import { TitleField } from './Rename';
import type { AgentInfo } from '@protocol/AgentInfo';
import { usableAgents } from '../lib/agentPrefs';
import type { SessionInfo } from '../protocol/types';
import { remoteClient, transport } from '../transport';
import { listed, useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx, fmtAgo, fmtSpan, fmtWhen, isToday } from '../lib/format';
import { pickFolder, projectName } from '../lib/folder';
import { Icon, IconButton, Menu, useNow } from './ui';
import { useHistoryUi } from './History';
import { NewAttemptsDialog, startIsolatedSubsession } from './Copies';
import { useGroups } from '../state/groups';
import { groupRows } from '../lib/groups';
import { DeleteGroupDialog, GroupSection, NewGroupEntry, NewGroupField, RowMenu, useRowDrag } from './Groups';
import { UpdateEntry } from './Updates';
import { ArchiveEntry } from './Removal';
import { AttentionEntry } from './Attention';
import { asks, attention } from '../lib/attention';
import { sessionProject } from '../lib/sessionProject';
import { spaceClient, useSpaceHistory } from '../lib/spaceClient';
import { loadWorkspace, saveWorkspace } from '../lib/workspace';
import { localControlsAvailable } from '../lib/availability';
import { SidebarGrip } from './SidebarEdge';

type Group = 'needs' | 'running' | 'today' | 'week' | 'earlier';
const GROUPS: { id: Group; label: Key; counted: boolean }[] = [
  { id: 'needs', label: 'sessions.group.needs', counted: true },
  { id: 'running', label: 'sessions.group.running', counted: true },
  { id: 'today', label: 'sessions.group.today', counted: false },
  { id: 'week', label: 'sessions.group.week', counted: false },
  { id: 'earlier', label: 'sessions.group.earlier', counted: false },
];

function groupOf(s: SessionInfo, childAsks: boolean): Group {
  if (s.state === 'waiting_for_user' || s.state === 'needs_balance' || childAsks || s.open_questions) return 'needs';
  if (s.state === 'running' || s.state === 'waiting_for_limit') return 'running';
  if (isToday(s.updated_at)) return 'today';
  return Date.now() - s.updated_at < 7 * 86_400_000 ? 'week' : 'earlier';
}

/** Until a limit wait ends, or how the retries go. */
function WaitText({ s }: { s: SessionInfo }) {
  const now = useNow(30_000);
  const w = s.limit_wait;
  if (w?.kind === 'offline') return <span className="trunc">{t('sessions.offline')}</span>;
  if (!w || w.kind === 'backoff') return <span className="trunc">{t('sessions.retrying', { attempt: w?.attempt ?? 1 })}</span>;
  return <span className="trunc">{w.until === null ? t('status.limit') : t('sessions.resumesIn', { span: fmtSpan(w.until - now) })}</span>;
}

/** What runs a session: the model, or the external agent that picks its own. */
const runsOn = (s: SessionInfo) => s.model ?? s.engine.agent_name ?? t('sessions.noModel');

const Row = memo(function Row({ s, active, nested, childAsks, dragged }: { s: SessionInfo; active: boolean; nested?: boolean; childAsks?: boolean; dragged?: boolean }) {
  const open = useApp((st) => st.open);
  const scheduled = useApp((st) => st.schedules.filter((x) => x.session_id === s.id && !x.done).length);
  const renaming = useApp((st) => st.renaming?.id === s.id && st.renaming.where === 'side');
  if (renaming) {
    return (
      <div className={cx('ses is-rename', active && 'on', nested && 'sub')} data-sid={s.id}>
        <span className="st idle" />
        <TitleField id={s.id} initial={s.title} className="title-side" />
      </div>
    );
  }
  return (
    <button type="button" className={cx('ses', active && 'on', nested && 'sub', dragged && 'is-drag')} aria-current={active || undefined} data-sid={s.id} data-title={s.title} onClick={() => void open(s.id)}>
      {s.open_questions ? (
        <span className="st wait" />
      ) : s.state === 'done' ? (
        <span className="st ok"><Icon name="check" /></span>
      ) : s.state === 'error' ? (
        <span className="st bad"><Icon name="alert" /></span>
      ) : s.state === 'waiting_for_limit' ? (
        <span className="st pz"><Icon name="hourglass" /></span>
      ) : s.state === 'needs_balance' ? (
        <span className="st bal"><Icon name="wallet" /></span>
      ) : (
        <span className={cx('st', childAsks || s.state === 'waiting_for_user' ? 'wait' : s.state === 'running' ? 'run' : 'idle')} />
      )}
      <span className="tt">
        <span className="trunc">{s.title}</span>
        {scheduled > 0 && <span className="ses-sch" role="img" aria-label={t('sessions.scheduled', { count: scheduled })} data-tip={t('sessions.scheduled', { count: scheduled })}><Icon name="clock" size="xs" /></span>}
      </span>
      <span className="mt">
        {nested && <span className="ses-model mono" data-tip={t('sessions.subsessionOn', { model: runsOn(s) })}>{runsOn(s)}</span>}
        {!!s.open_questions && <><span className="hl">{t('status.question')}</span><span>{fmtAgo(s.updated_at)}</span></>}
        {!s.open_questions && <>
        {s.state === 'waiting_for_user' && <><span className="hl">{t('status.approval')}</span><span>{fmtAgo(s.updated_at)}</span></>}
        {s.state === 'running' && !childAsks && <span className="trunc">{nested ? t('status.running') : t('sessions.runningOn', { model: runsOn(s) })}</span>}
        {s.state === 'running' && childAsks && <><span className="hl">{t('status.approval')}</span><span className="trunc">{t('sessions.subagentAsks')}</span></>}
        {s.state === 'error' && <><span className="er trunc">{t('status.failed')}</span><span>{fmtWhen(s.updated_at)}</span></>}
        {s.state === 'done' && <span className="trunc">{t('sessions.doneAt', { when: fmtWhen(s.updated_at) })}</span>}
        {s.state === 'idle' && <span className="trunc">{t('sessions.idleAt', { when: fmtWhen(s.updated_at) })}</span>}
        {s.state === 'waiting_for_limit' && <><span className="hl">{t(s.limit_wait?.kind === 'offline' ? 'status.offline' : 'status.limit')}</span><WaitText s={s} /></>}
        {s.state === 'needs_balance' && <><span className="hl">{t('status.balance')}</span><span className="trunc">{t('sessions.needsBalance')}</span></>}
        </>}
      </span>
    </button>
  );
});

/** A new session on Henia's own agent or on one of the CLI agents found on this computer. */
function EngineMenu({ disabled }: { disabled: boolean }) {
  const { newSession } = useApp.getState();
  const defaultModel = useApp((s) => s.defaultModel);
  const providers = useApp((s) => s.providers);
  const [agents, setAgents] = useState<AgentInfo[] | null>(null);
  const provider = providers.find((p) => p.id === defaultModel?.provider_id);
  const activeId = useApp((s) => s.activeId);
  const [attempts, setAttempts] = useState(false);
  if (!localControlsAvailable()) return null;
  return (
    <>
    <Menu
      trigger={(p) => (
        <button
          type="button"
          className="btn btn-secondary btn-icon"
          aria-label={t('sessions.engineMenu')}
          data-tip={t('sessions.engineMenu')}
          disabled={disabled}
          {...p}
          onClick={() => {
            p.onClick();
            if (agents === null) transport.request({ type: 'DetectAgents' }).then((r) => setAgents(usableAgents(r.agents)), () => setAgents([]));
          }}
        >
          <Icon name="down" />
        </button>
      )}
    >
      {(close) => (
        <>
          <div className="mh caps">{t('sessions.newWith')}</div>
          {(!spaceClient || providers.some((p) => p.has_api_key)) && <button type="button" role="menuitem" className="mi two" onClick={() => { close(); void newSession(undefined, null); }}>
            <Icon name="cpu" size="sm" />
            <span className="grow"><span className="trunc">{t('sessions.engineHenia')}</span>{defaultModel && <small className="trunc">{t('sessions.engineHeniaNote', { provider: provider?.name ?? defaultModel.provider_id, model: defaultModel.model })}</small>}</span>
          </button>}
          {agents === null && <div className="mh xs t3">{t('sessions.agentsLoading')}</div>}
          {agents?.map((a) => (
            <button key={a.id} type="button" role="menuitem" className="mi two" onClick={() => { close(); void newSession(undefined, a.id); }}>
              <Icon name="term" size="sm" />
              <span className="grow"><span className="trunc">{a.name}</span><small className="trunc">{[a.executable, a.version].filter(Boolean).join(' ')}</small></span>
            </button>
          ))}
          {activeId && !remoteClient && (
            <>
              <div className="mh caps">{t('sessions.inThisSession')}</div>
              <button type="button" role="menuitem" className="mi two" onClick={() => { close(); setAttempts(true); }}>
                <Icon name="layers" size="sm" />
                <span className="grow"><span className="trunc">{t('copies.newAttempts')}</span><small className="trunc">{t('copies.newAttemptsNote')}</small></span>
              </button>
              <button type="button" role="menuitem" className="mi two" onClick={() => { close(); void startIsolatedSubsession(); }}>
                <Icon name="branch" size="sm" />
                <span className="grow"><span className="trunc">{t('copies.newSubsession')}</span><small className="trunc">{t('copies.newSubsessionNote')}</small></span>
              </button>
            </>
          )}
        </>
      )}
    </Menu>
    {attempts && <NewAttemptsDialog onClose={() => setAttempts(false)} />}
    </>
  );
}

function SpaceHistoryEntries({ projectPath, query }: { projectPath: string; query: string }) {
  const projects = useSpaceHistory((s) => s.projects);
  const sessions = useSpaceHistory((s) => s.sessions);
  const imports = useApp((s) => s.externalSessions);
  const summaries = useApp((s) => s.summaries);
  const [opening, setOpening] = useState<string | null>(null);
  const [collapsed, setCollapsed] = useState(() => ({ ...loadWorkspace().collapsedPlatformSessions }));
  const listId = useId();
  const expanded = !!query || !collapsed[projectPath];
  const project = projects.find((p) => p.path === projectPath);
  if (!project) return null;
  const rows = sessions.filter((s) => s.project === project.name && (!s.native_id || !summaries.some((own) => own.id === imports[s.native_id!] && listed(own))) && (!query || s.title.toLowerCase().includes(query))).sort((a, b) => b.last - a.last);
  const open = async (s: typeof sessions[number]) => {
    if (opening) return;
    setOpening(s.id);
    try {
      if (!s.native_id) throw new Error(t('space.cannotResume'));
      await useApp.getState().openExternalSession(projectPath, s.tool, s.native_id, s.title);
    } catch (error) { useApp.getState().fail(String(error)); }
    finally { setOpening(null); }
  };
  return <div className="platform-sessions" role="group" aria-label={t('space.platformSessions')}>
    <button type="button" className="grp" aria-expanded={expanded} aria-controls={listId} onClick={() => setCollapsed((old) => { const value = { ...old, [projectPath]: !old[projectPath] }; saveWorkspace((w) => { w.collapsedPlatformSessions = value; }); return value; })}><Icon name={expanded ? 'down' : 'right'} size="xs" /><span className="caps trunc">{t('space.platformSessions')}</span><span className="n">{rows.length}</span></button>
    {expanded && <div id={listId}>{rows.map((s) => <button key={s.id} className="ses" disabled={!!opening} onClick={() => void open(s)}>{opening === s.id ? <span className="spin" /> : <Icon name="queue" size="sm" />}<span className="tt"><span className="trunc">{s.title || t('space.untitled')}</span><small>{s.tool}</small></span></button>)}</div>}
  </div>;
}

export function Sidebar() {
  // Separate selectors: streamed tokens change the store but none of these values.
  const projects = useApp((s) => s.projects);
  const projectPath = useApp((s) => s.projectPath);
  const platformProject = useSpaceHistory((s) => s.projects.some((p) => p.path === projectPath));
  const summaries = useApp((s) => s.summaries);
  const activeId = useApp((s) => s.activeId);
  const view = useApp((s) => s.view);
  const activeTasks = useApp((s) => s.schedules.filter((x) => !x.done && !x.paused).length);
  const { setProject, addProject, removeProject, newSession, setView } = useApp.getState();
  const [query, setQuery] = useState<string | null>(null);
  const [starting, setStarting] = useState(false);
  const [collapsed, setCollapsed] = useState(() => ({ ...loadWorkspace().collapsedChildren }));
  const q = (query ?? '').trim().toLowerCase();
  // Subagents live in their parent's feed. Subsessions are listed under their parent.
  const inProject = summaries.filter((s) => sessionProject(s, summaries) === projectPath && s.kind !== 'subagent' && listed(s));
  const matches = inProject.filter((s) => s.title.toLowerCase().includes(q));
  const list = matches.filter((s) => !s.parent_id || !matches.some((p) => p.id === s.parent_id));
  const childrenOf = (id: string) => matches.filter((s) => s.parent_id === id);
  const asking = new Set(attention(summaries).filter((i) => asks(i) && i.asker !== i.sessionId).map((i) => i.sessionId));
  const settings = view === 'providers' || view === 'prompt' || view === 'general' || view === 'appearance';
  const groups = useGroups((s) => s.groups);
  const creating = useGroups((s) => s.creating);
  const { sections, ungrouped } = groupRows(list, groups, !!q);
  const needsYou = (s: SessionInfo) => groupOf(s, asking.has(s.id)) === 'needs';
  const { drag, onPointerDown, ghost } = useRowDrag();
  const [rowMenu, setRowMenu] = useState<{ id: string; x: number; y: number } | null>(null);
  useEffect(() => useGroups.getState().load(), []);
  // A top-level row with its subsessions nested under it, in a group or in a time section.
  const rowsOf = (s: SessionInfo, nested = false, seen = new Set<string>()): ReactNode => {
    if (seen.has(s.id)) return null;
    const next = new Set(seen).add(s.id);
    return (
    <div key={s.id} role="group" aria-label={s.title}>
      <div className={cx('ses-parent-row', childrenOf(s.id).length > 0 && 'has-children')}>
        <Row s={s} nested={nested} active={view === 'session' && s.id === activeId} childAsks={asking.has(s.id)} dragged={drag?.id === s.id} />
        {childrenOf(s.id).length > 0 && <button type="button" className="xbtn ses-fold" aria-expanded={!!q || !collapsed[s.id]} aria-controls={`child-list-${s.id}`} aria-label={t(collapsed[s.id] && !q ? 'sessions.expandChildren' : 'sessions.collapseChildren')} onClick={() => setCollapsed((old) => { const value = { ...old, [s.id]: !old[s.id] }; saveWorkspace((w) => { w.collapsedChildren = value; }); return value; })}><Icon name={collapsed[s.id] && !q ? 'right' : 'down'} size="sm" /></button>}
      </div>
      {(!!q || !collapsed[s.id]) && <div id={`child-list-${s.id}`}>{childrenOf(s.id).map((c) => rowsOf(c, true, next))}</div>}
    </div>
    );
  };

  const openFolder = async () => {
    const path = await pickFolder(t('folder.choose'));
    if (path) addProject(path);
  };

  return (
    <aside className="side island nest" aria-label={t('sessions.label')}>
      <SidebarGrip />
      <div className="side-top">
        <Menu
          trigger={(p) => (
            <button type="button" className="proj" {...p}>
              <span className="pi"><Icon name="folder" size="sm" /></span>
              <span className="grow"><b className="trunc">{projectPath ? projectName(projectPath) : t('project.none')}</b><small className="trunc">{projectPath || t('project.openToStart')}</small></span>
              <Icon name="updown" size="sm" className="t3" />
            </button>
          )}
        >
          {(close) => (
            <>
              <div className="mh caps">{t('project.title')}</div>
              {projects.map((path) => (
                <div key={path} className="row project-option">
                <button
                  type="button"
                  role="menuitemradio"
                  aria-checked={path === projectPath}
                  className={cx('mi two grow', path === projectPath && 'is-sel')}
                  onClick={() => {
                    setProject(path);
                    close();
                  }}
                >
                  <Icon name="folder" size="sm" />
                  <span className="grow"><span className="trunc">{projectName(path)}</span><small className="trunc">{path}</small></span>
                  <span className="end">{path === projectPath && <Icon name="check" size="sm" />}</span>
                </button>
                {!remoteClient && <button type="button" className="xbtn" aria-label={t('project.remove', { name: projectName(path) })} data-tip={t('project.remove', { name: projectName(path) })} onClick={() => removeProject(path)}>
                  <Icon name="x" size="sm" />
                </button>}
                </div>
              ))}
              {!remoteClient && projects.length > 0 && <hr />}
              {!remoteClient && <button
                type="button"
                role="menuitem"
                className="mi"
                onClick={() => {
                  close();
                  void openFolder();
                }}
              >
                <Icon name="plus" size="sm" /><span className="trunc">{t('project.open')}</span>
              </button>}
            </>
          )}
        </Menu>
        <div className="row gap-1">
          {localControlsAvailable() && <button type="button" className="btn btn-secondary btn-start grow" disabled={!projectPath || starting} data-tip={t('sessions.newTip', { key: t('key.newSession') })} onClick={() => { setStarting(true); void newSession().finally(() => setStarting(false)); }}>
            {starting ? <span className="spin" /> : <Icon name="plus" />}<span className="trunc">{t('sessions.new')}</span>
          </button>}
          <EngineMenu disabled={!projectPath || starting} />
          <IconButton label={t('sessions.search')} icon="search" pressed={query !== null} onClick={() => setQuery(query === null ? '' : null)} />
        </div>
        {query !== null && (
          <span className="in-wrap">
            <Icon name="search" size="sm" />
            <input
              className="input"
              autoFocus
              placeholder={t('sessions.search')}
              aria-label={t('sessions.search')}
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Escape') setQuery(null);
                if (e.key === 'Enter' && query.trim() && localControlsAvailable()) useHistoryUi.getState().openSearch(query);
              }}
            />
          </span>
        )}
        {localControlsAvailable() && query !== null && query.trim() && (
          <button type="button" className="nav search-in" onClick={() => useHistoryUi.getState().openSearch(query)}>
            <Icon name="search" size="sm" /><span className="trunc">{t('sessions.searchContent', { query: query.trim() })}</span>
          </button>
        )}
      </div>

      <nav
        className={cx('side-list scroll', drag && 'is-dragging')}
        aria-label={t('sessions.list')}
        onPointerDown={onPointerDown}
        onKeyDown={(e) => {
          if ((e.key !== 'F2' && e.key !== 'Delete') || remoteClient) return;
          const row = (e.target as HTMLElement).closest<HTMLElement>('[data-sid]');
          if (!row || row.classList.contains('is-rename')) return;
          e.preventDefault();
          if (e.key === 'F2') useApp.getState().startRename(row.dataset.sid!, 'side');
          else useApp.getState().askDelete(row.dataset.sid!);
        }}
        onContextMenu={(e) => {
          const row = (e.target as HTMLElement).closest<HTMLElement>('[data-sid]');
          if (!row || remoteClient) return;
          e.preventDefault();
          setRowMenu({ id: row.dataset.sid!, x: e.clientX, y: e.clientY });
        }}
      >
        {/* What waits comes first: everywhere on the row, in this project below it. */}
        {!q && <AttentionEntry />}
        {!q && ungrouped.some(needsYou) && <div role="group" aria-label={t('sessions.group.needs')}>{ungrouped.filter(needsYou).map((s) => rowsOf(s))}</div>}
        {(sections.length > 0 || creating) && (
          <div className="pgrps">
            {sections.map(({ group, rows }, i) => (
              <GroupSection key={group.id} group={group} count={rows.length} waiting={rows.some((r) => needsYou(r) || childrenOf(r.id).some(needsYou))} searching={!!q} first={i === 0} last={i === sections.length - 1} over={drag?.over === group.id}>
                {rows.map((s) => rowsOf(s))}
              </GroupSection>
            ))}
            <NewGroupField />
          </div>
        )}
        {!q && <NewGroupEntry />}
        <div className={cx('pgrp-rest', drag?.over === '' && 'is-over')} data-drop="">
          {GROUPS.map((g) => {
            const rows = g.id === 'needs' && !q ? [] : ungrouped.filter((s) => groupOf(s, asking.has(s.id)) === g.id);
            if (!rows.length) return null;
            return (
              <div key={g.id} role="group" aria-label={t(g.label)}>
                <div className="grp"><span className="caps trunc">{t(g.label)}</span>{g.counted && <span className="n">{rows.length}</span>}</div>
                {rows.map((s) => rowsOf(s))}
              </div>
            );
          })}
        </div>
        <SpaceHistoryEntries projectPath={projectPath} query={q} />
        {!list.length && !platformProject && (
          <div className="empty nest side-empty">
            <span className="ic"><Icon name="queue" /></span>
            <b>{q ? t('sessions.nothingFound') : t('sessions.none')}</b>
            <p>{q ? t('sessions.nothingFoundText') : t('sessions.noneText')}</p>
          </div>
        )}
      </nav>
      {ghost}
      {rowMenu && <RowMenu sessionId={rowMenu.id} at={rowMenu} onClose={() => setRowMenu(null)} />}
      <DeleteGroupDialog />

      <div className="side-foot">
        <UpdateEntry />
        <ArchiveEntry />
        <button type="button" className={cx('nav', view === 'tasks' && 'on')} onClick={() => setView('tasks')}>
          <Icon name="clock" /><span className="trunc">{t('nav.tasks')}</span>
          {activeTasks > 0 && <span className="end"><span className="n num">{activeTasks}</span></span>}
        </button>
        <button type="button" className={cx('nav', view === 'connectors' && 'on')} onClick={() => setView('connectors')}>
          <Icon name="plug" /><span className="trunc">{t('nav.connectors')}</span>
        </button>
        <button type="button" className={cx('nav', view === 'skills' && 'on')} onClick={() => setView('skills')}>
          <Icon name="layers" /><span className="trunc">{t('nav.skills')}</span>
        </button>
        <button type="button" className={cx('nav', settings && 'on')} onClick={() => setView('providers')}>
          <Icon name="gear" /><span className="trunc">{t('nav.settings')}</span>
        </button>
      </div>
    </aside>
  );
}
