import { lazy, Suspense, useCallback, useEffect, useRef, useState } from 'react';
import type { LimitWait, SessionState } from './protocol/types';
import { useActive, useApp } from './state/store';
import { t } from './i18n';
import { cx, fmtSpan } from './lib/format';
import { projectName } from './lib/folder';
import { Composer } from './components/Composer';
import { ContextPanel } from './components/ContextPanel';
import { CopiesChip, OrphanCopies } from './components/Copies';
import { PullChip } from './components/PullRequest';
import { isOpen, usePulls } from './lib/pull';
import { MoveNotice } from './lib/dataFolder';
import { BudgetOverlay, showBudget } from './components/Budget';
import { Feed } from './components/Feed';
import { ReviewPanel } from './components/ReviewPanel';
import { EngineMenu } from './components/blocks';
import { Sidebar } from './components/Sidebar';
import { SidebarEdge, SidebarToggle } from './components/SidebarEdge';
import { SpendChip } from './components/Spend';
import { Tray, TrayPreview } from './components/Tray';
import { LanguageSwitch } from './components/rows';
import { Splash } from './components/Splash';
import { UpdateDialog } from './components/Updates';
import { showcaseTray } from './lib/showcase';
import { Icon, IconButton, Mark, Menu, Tooltips, useNow } from './components/ui';
import { isMac, ownControls, WindowControls } from './components/WindowControls';
import { isDesktop, remoteClient } from './transport';
import { PushMenu } from './remote/PushMenu';
import { Onboarding } from './screens/Onboarding';
import { setContext, track, usePrivacy } from './lib/privacy';
import { useUpdates } from './lib/updates';
import { shell } from './lib/shell';
import { localeTag } from './i18n';
import { Palette } from './components/Palette';
import { HistoryDialogs } from './components/History';
import { OrphanProcesses } from './screens/Processes';
import { installBuiltins } from './lib/builtins';
import { hasEngines, installEngineCommands, useEngines } from './lib/engines';
import { EngineOverlays } from './components/Money';
import { installExport } from './lib/exportCommands';
import { exportSession } from './lib/exportCommands';
import { installQuickHost } from './quick/host';
import { setScope, useAppearance } from './lib/appearance';
import { percent, scaleKey, setScale, stepScale, useScale } from './lib/scale';
import { newTerminal } from './lib/terminals';
import { explorerAvailable } from './lib/explorer';
import { ScopeDialog } from './components/Scope';
import { SignInDialog } from './components/SignIn';
import { SessionStyles } from './components/SessionStyles';
import { SessionAutoContinue } from './components/SessionAutoContinue';
import { installGroupCommands, showMoveToGroup } from './components/Groups';
import { ArchiveDialog, DeleteSessionDialog, installRemovalCommands, RemovalItems, UndoToast } from './components/Removal';
import { TitleField } from './components/Rename';
import { TaskEditorDialog } from './components/TaskEditor';
import { installTaskCommands } from './lib/taskCommands';
import { installProjectCommands } from './lib/projectCommands';
import { isStopShortcut } from './lib/stopShortcut';
import { phoneViewport } from './lib/phoneViewport';
import { syncLookWithPhone } from './lib/lookSync';
import { localControlsAvailable, panelTabAvailable } from './lib/availability';
import { SpaceSetup, SpaceDialogs, SpaceSwitcher } from './components/Spaces';
import { useSpaces } from './state/spaces';
import { spaceClient, syncSpaceSidebar, syncSpacePanel } from './lib/spaceClient';
import { useSpacePanel, setSpacePanel } from './state/spacePanel';
import { tellAttention, useAttention, watchSeen } from './state/attention';
import { AttentionQueue, useCounts } from './components/Attention';
import { SpaceRuntime } from './components/SpaceRuntime';

installBuiltins();
installEngineCommands();
installGroupCommands();
installRemovalCommands();
installExport();
installQuickHost();
installProjectCommands();
installTaskCommands();

/** Time until the window was first ready, taken once. */
const coldStart = Math.round(globalThis.performance?.now() ?? 0);
let started = false;

/** What the batches need from the UI, and the start of this run: only while the user agreed. */
function useUsageData(theme: string) {
  const consent = usePrivacy((s) => s.status?.consent);
  const update = useUpdates((s) => s.view);
  useEffect(() => {
    if (!localControlsAvailable()) return;
    void usePrivacy.getState().load();
  }, []);
  useEffect(() => {
    if (!localControlsAvailable() || consent !== 'on') return;
    if (!started) {
      started = true;
      track('app_start', { cold_start_ms: coldStart });
    }
    const base = { locale: localeTag().slice(0, 12), theme, channel: update?.channel ?? null, auto_update: update?.auto ?? null, close_to_tray: null };
    if (shell) void shell.settings().then((x) => setContext({ ...base, close_to_tray: x.close_to_tray }), () => setContext(base));
    else setContext(base);
  }, [consent, theme, update?.channel, update?.auto]);
}

// Settings load on first open, so the session view starts lighter.
const Settings = lazy(() => import('./screens/Settings').then((m) => ({ default: m.Settings })));
const SettingsNav = lazy(() => import('./screens/Settings').then((m) => ({ default: m.SettingsNav })));

/** The core assumes this window when the provider reports none. */

/** Time left until a moment, ticking. */
function Countdown({ until }: { until: number }) {
  const now = useNow();
  return <span className="num">{fmtSpan(until - now)}</span>;
}

function StatusBadge({ state, wait, questions }: { state: SessionState; wait: LimitWait | null; questions?: number }) {
  if (questions && state !== 'running') return <span className="badge wait"><Icon name="chat" />{t('status.question')}</span>;
  if (state === 'running') return <span className="badge run"><span className="spin" />{t('status.running')}</span>;
  if (state === 'waiting_for_user') return <span className="badge wait"><Icon name="shield" />{t('status.approval')}</span>;
  if (state === 'done') return <span className="badge ok"><Icon name="check" />{t('status.done')}</span>;
  if (state === 'error') return <span className="badge bad"><Icon name="alert" />{t('status.failed')}</span>;
  if (state === 'waiting_for_limit' && wait?.kind === 'offline') return <span className="badge wait"><Icon name="offline" />{t('status.offline')}</span>;
  if (state === 'waiting_for_limit') return <span className="badge wait"><Icon name="hourglass" />{wait?.kind === 'backoff' ? t('status.retrying') : wait?.until ? <>{t('status.limit')} · <Countdown until={wait.until} /></> : t('status.limit')}</span>;
  if (state === 'needs_balance') return <span className="badge bad"><Icon name="wallet" />{t('status.balance')}</span>;
  return <span className="badge">{t('status.idle')}</span>;
}

/**
 * A thin bar while a provider cannot be reached, named, so that a local model still
 * working is not mistaken for the whole network being down.
 */
function OfflineBar({ onResize }: { onResize(height: number): void }) {
  const bar = useRef<HTMLDivElement>(null);
  const summaries = useApp((s) => s.summaries);
  const providers = useApp((s) => s.providers);
  const engines = [...new Set(summaries.filter((s) => s.limit_wait?.kind === 'offline').map((s) => s.limit_wait!.engine))];
  const visible = engines.length > 0;
  useEffect(() => {
    const element = bar.current;
    if (!element) { onResize(0); return; }
    // The bar sits under the session header, which wraps to more rows on a phone.
    const head = element.parentElement?.querySelector<HTMLElement>('.main-h');
    const measure = () => {
      if (head) element.style.top = `${head.offsetHeight}px`;
      onResize(element.offsetHeight);
    };
    const observer = new ResizeObserver(measure);
    measure();
    observer.observe(element);
    if (head) observer.observe(head);
    return () => { observer.disconnect(); onResize(0); };
  }, [visible, onResize]);
  if (!engines.length) return null;
  const names = engines.map((e) => {
    const [kind, id] = e.split(':');
    return kind === 'provider' ? (providers.find((p) => p.id === id)?.name ?? id) : id;
  });
  return (
    <div ref={bar} className="offline-bar" role="status">
      <Icon name="offline" size="sm" />
      <b className="trunc">{t('offline.bar', { name: names.join(', ') })}</b>
      <span className="t3 trunc">{t('offline.barNote')}</span>
    </div>
  );
}

/** The session title, opening the session menu: compact now and export. */
function SessionMenu({ title, id, onReview }: { title: string; id: string; onReview: () => void }) {
  const compacting = useApp((s) => s.compacting.includes(id));
  const renaming = useApp((s) => s.renaming?.id === id && s.renaming.where === 'head');
  if (renaming) return <TitleField id={id} initial={title} className="title-head" />;
  const save = (format: 'md' | 'html', close: () => void) => {
    close();
    void exportSession(id, format).catch(useApp.getState().fail);
  };
  return (
    <Menu
      trigger={(p) => (
        <button type="button" className="ses-title" aria-label={t('session.menu')} {...p} onDoubleClick={() => !remoteClient && useApp.getState().startRename(id, 'head')}>
          <h3 className="trunc">{title}</h3><Icon name="down" size="xs" />
        </button>
      )}
    >
      {(close) => (
        <>
          {!remoteClient && (
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); onReview(); }}>
              <Icon name="eye" size="sm" /><span className="trunc">{t('review.title')}</span>
            </button>
          )}
          {!remoteClient && (
            <button type="button" role="menuitem" className="mi" data-act="pull" onClick={() => { close(); usePulls.getState().show(id, isOpen(usePulls.getState().views[id]?.pull) ? 'details' : 'compose'); }}>
              <Icon name="pull" size="sm" /><span className="trunc">{t('pull.menu')}</span>
            </button>
          )}
          {!remoteClient && (
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); useApp.getState().startRename(id, 'head'); }}>
              <Icon name="pencil" size="sm" /><span className="trunc">{t('session.rename')}</span>
              <span className="end"><kbd>F2</kbd></span>
            </button>
          )}
          {!remoteClient && <button type="button" role="menuitem" className="mi" disabled={compacting} onClick={() => { useApp.getState().compactNow(); close(); }}>
            <Icon name="layers" size="sm" /><span className="trunc">{compacting ? t('session.compacting') : t('session.compactNow')}</span>
            <span className="end"><kbd>{t('session.compactCommand')}</kbd></span>
          </button>}
          {hasEngines() && (
            <button type="button" role="menuitem" className="mi" data-act="limits" onClick={() => { close(); useEngines.getState().open('limits'); }}>
              <Icon name="wallet" size="sm" /><span className="trunc">{t('cmd.limits')}</span>
            </button>
          )}
          {!remoteClient && <button type="button" role="menuitem" className="mi" data-act="budget" onClick={() => { close(); showBudget(id); }}>
            <Icon name="hourglass" size="sm" /><span className="trunc">{t('budget.menu')}</span>
          </button>}
          {!remoteClient && (
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); showMoveToGroup(id); }}>
              <Icon name="folder" size="sm" /><span className="trunc">{t('groups.moveTo')}</span>
            </button>
          )}
          {!remoteClient && <SessionStyles id={id} close={close} />}
          {!remoteClient && <SessionAutoContinue id={id} close={close} />}
          {remoteClient && !spaceClient && <PushMenu />}
          <div className="mh caps">{t('cmd.export')}</div>
          <button type="button" role="menuitem" className="mi" onClick={() => save('md', close)}>
            <Icon name="file" size="sm" /><span className="trunc">{t('export.asMarkdown')}</span>
          </button>
          <button type="button" role="menuitem" className="mi" onClick={() => save('html', close)}>
            <Icon name="globe" size="sm" /><span className="trunc">{t('export.asHtml')}</span>
          </button>
          <hr />
          <RemovalItems id={id} close={close} />
        </>
      )}
    </Menu>
  );
}

function WorkspaceStart() {
  const projectPath = useApp((s) => s.projectPath);
  const [starting, setStarting] = useState(false);
  const create = async () => {
    if (remoteClient) { useApp.getState().showList(); return; }
    setStarting(true);
    try { await useApp.getState().newSession(); }
    finally { setStarting(false); }
  };
  return <section className="main workspace-start island nest" aria-label={t('space.startTitle')}>
    <div className="workspace-start-back m-only"><IconButton label={t('mobile.sessions')} icon="left" onClick={() => useApp.getState().showList()} /></div>
    <div className="empty">
      <span className="ic"><Icon name="folder" /></span>
      <h2>{projectPath ? projectName(projectPath) : t('space.startTitle')}</h2>
      <p>{t(remoteClient ? 'phone.chooseText' : projectPath ? 'space.startNote' : 'project.openToStart')}</p>
      <button type="button" className="btn btn-primary btn-lg workspace-start-create" disabled={(!projectPath && !remoteClient) || starting} onClick={() => void create()}>{starting ? <span className="spin" /> : <Icon name={remoteClient ? 'left' : 'plus'} />}{t(remoteClient ? 'mobile.sessions' : starting ? 'space.startCreating' : 'space.startCreate')}</button>
    </div>
  </section>;
}

function Main() {
  const summary = useActive((s) => s.summary);
  const sessionId = useApp((s) => s.activeId);
  const [reviewOpen, setReviewOpen] = useState(false);
  const panelOpen = useApp((s) => panelTabAvailable(s.panelTab) && s.panelOpen);
  const setPanel = useApp((s) => s.setPanel);
  const main = useRef<HTMLElement>(null);
  const onComposerResize = useCallback((h: number) => main.current?.style.setProperty('--composer-h', `${h}px`), []);
  const onOfflineResize = useCallback((h: number) => main.current?.style.setProperty('--offline-h', `${h}px`), []);
  // Only a window the agent or the model catalog reported: no made-up limit.
  const limit = summary?.context_limit ?? summary?.model_info?.context_length ?? null;
  const providerName = useApp((s) => s.providers.find((p) => p.id === summary?.provider_id)?.name);
  const currentProject = useApp((s) => s.projectPath);

  const asking = useCounts().asking;

  if (!sessionId) return <WorkspaceStart />;

  return (
    <section className="main island nest" ref={main} aria-label={t('session.label')}>
      <div className="main-h">
        <span className={cx('m-only sb-toggle', asking > 0 && 'asks')}><IconButton label={asking > 0 ? `${t('mobile.sessions')}. ${t('attention.asking', { count: asking })}` : t('mobile.sessions')} icon="left" onClick={() => useApp.getState().showList()} /></span>
        {summary ? <SessionMenu title={summary.title} id={summary.id} onReview={() => setReviewOpen(true)} /> : <h3 className="trunc" />}
        {summary && <StatusBadge state={summary.state} wait={summary.limit_wait} questions={summary.open_questions} />}
        {/* A phone in a workspace may not move the session to another engine: its name only. */}
        {summary && remoteClient && spaceClient && summary.engine.kind === 'agent' && (
          <span className="chip engine-chip"><Icon name="term" /><span className="trunc">{summary.engine.agent_name}</span></span>
        )}
        {summary && !(remoteClient && spaceClient) && (summary.engine.kind === 'agent' || hasEngines()) && (
          <EngineMenu
            trigger={(p) => {
              const name = summary.engine.kind === 'agent' ? (summary.engine.agent_name ?? '') : (providerName ?? summary.provider_id ?? '');
              const tip = summary.engine.kind === 'agent' ? t('session.promptByAgent', { agent: name }) : t('engines.chip', { engine: name });
              return (
                <button type="button" className="chip engine-chip" {...p} aria-label={tip} data-tip={tip}>
                  <Icon name={summary.engine.kind === 'agent' ? 'term' : 'cpu'} /><span className="trunc">{name}</span><Icon name="down" size="xs" />
                </button>
              );
            }}
          />
        )}
        {summary?.engine.kind === 'agent' && summary.engine.memory === 'tools_only' && (
          <span className="chip mem-chip" aria-label={t('prompt.memoryAgent.tools_only', { agent: summary.engine.agent_name ?? '' })} data-tip={t('prompt.memoryAgent.tools_only', { agent: summary.engine.agent_name ?? '' })}>
            <Icon name="memory" />{t('session.memoryTools')}
          </span>
        )}
        <span className="grow" />
        {summary && <PullChip key={`pull-${summary.id}`} session={summary.id} />}
        {summary && !remoteClient && <CopiesChip />}
        {summary && (
          <>
            {/* The project is in the path above; the chip says so only when the session works elsewhere. */}
            {summary.project_path !== currentProject && <span className="chip mono" data-tip={summary.project_path}><Icon name="folder" /><span className="trunc">{projectName(summary.project_path)}</span></span>}
            <SpendChip context={{ tokens: summary.context_tokens, limit }} />
          </>
        )}
        {remoteClient && <IconButton label={panelOpen ? t('panel.hide') : t('panel.show')} icon="panel-r" pressed={panelOpen} onClick={() => setPanel(!panelOpen, spaceClient ? 'files' : 'preview')} />}
      </div>
      <OfflineBar onResize={onOfflineResize} />
      <Feed key={`feed-${sessionId}`} />
      <Composer key={`comp-${sessionId}`} onResize={onComposerResize} />
      {reviewOpen && sessionId && <ReviewPanel key={sessionId} sessionId={sessionId} onClose={() => setReviewOpen(false)} />}
    </section>
  );
}

/** The interface scale for a moment after a shortcut changed it, at the bottom in the middle. */
function ScaleToast() {
  const { scale, flash } = useScale();
  if (!flash) return null;
  return <div className="scale-toast nest" role="status">{t('general.scaleNow', { scale: percent(scale) })}</div>;
}

/** A failed command or a lost connection, in the bottom right corner. */
function Toasts() {
  const toast = useApp((s) => s.toast);
  const connection = useApp((s) => s.connection);
  const undo = useApp((s) => s.undo);
  if (!toast && !undo && connection !== 'closed') return null;
  return (
    <div className="toasts" role="status">
      <UndoToast />
      {connection === 'closed' && (
        <div className="toast nest warn">
          <span className="spin" />
          <div className="grow"><b>{t('toast.lost')}</b><p>{t('toast.lostText')}</p></div>
        </div>
      )}
      {toast && (
        <div className="toast nest bad">
          <Icon name="alert" />
          <div className="grow"><b>{t('toast.failed')}</b><p>{toast}</p></div>
          <button type="button" className="xbtn" aria-label={t('toast.dismiss')} data-tip={t('toast.dismiss')} onClick={() => useApp.setState({ toast: null })}><Icon name="x" /></button>
        </div>
      )}
    </div>
  );
}

export function App() {
  const office = useSpaces((s) => s.profiles.find((p) => p.id === s.activeId));
  const fullOffice = !!office?.runtime_url;
  const profiles = useSpaces((s) => s.profiles);
  const visitedSpaces = useSpaces((s) => s.visited);
  const spaceId = useSpaces((s) => s.activeId);
  const spaceName = useSpaces((s) => s.profiles.find((p) => p.id === s.activeId)?.name);
  const view = useApp((s) => s.view);
  const [hostSettings, setHostSettings] = useState(false);
  const showHostSettings = hostSettings && view !== 'session' && view !== 'welcome';
  useEffect(() => {
    const spaces = useSpaces.subscribe((next, before) => { if (next.activeId !== before.activeId) setHostSettings(false); });
    const views = useApp.subscribe((next) => { if (next.view === 'session' || next.view === 'welcome') setHostSettings(false); });
    return () => { spaces(); views(); };
  }, []);
  const shared = useAppearance((s) => s.sync);
  // The window wears the look of the space on screen (the shared one unless spaces are told apart).
  useEffect(() => { setScope(spaceId); useApp.getState().syncLook(); }, [spaceId, shared]);
  const theme = useApp((s) => s.theme);
  const panelOpen = useApp((s) => !!s.activeId && panelTabAvailable(s.panelTab) && s.panelOpen);
  const panelWidth = useApp((s) => s.panelWidth);
  const sidebarWidth = useApp((s) => s.sidebarWidth);
  const hasSession = useApp((s) => !!s.activeId);
  const spacePanel = useSpacePanel((s) => !!spaceId && s.open[spaceId] === true);
  const toggleTheme = useApp((s) => s.toggleTheme);
  const localeVersion = useApp((s) => s.localeVersion);
  const title = useActive((s) => s.summary.title);
  const projectPath = useApp((s) => s.projectPath);
  const mobileList = useApp((s) => s.mobileList);
  const sidebarOff = useApp((s) => s.sidebarOff);
  const [peek, setPeek] = useState(false);
  // The list can be folded wherever there is one: in a session of this device, and in an Office
  // space, where the list belongs to the page in the frame and the shell only keeps the shared value.
  const foldable = (view === 'session' && !spaceId) || (fullOffice && !showHostSettings);
  const foldableNow = useRef(foldable);
  useEffect(() => { foldableNow.current = foldable; }, [foldable]);
  const folded = view === 'session' && !spaceId && sidebarOff;
  useUsageData(theme);
  // Inside an Office frame the fold is the shell's value, kept in step both ways.
  useEffect(() => syncLookWithPhone(), []);
  useEffect(() => tellAttention(), []);
  useEffect(() => watchSeen(() => !!useSpaces.getState().activeId || (remoteClient && useApp.getState().mobileList), (look) => useSpaces.subscribe(look)), []);
  useEffect(() => syncSpacePanel({
    get: () => useApp.getState().panelOpen,
    // The panel opens on what it was closed on. Only a page that has not chosen a tab yet starts on the files.
    set: (open) => { const state = useApp.getState(); state.setPanel(open, open && state.panelTab === 'plan' ? 'files' : undefined); },
    subscribe: (listener) => useApp.subscribe((state, before) => { if (state.panelOpen !== before.panelOpen) listener(state.panelOpen); }),
  }), []);
  useEffect(() => syncSpaceSidebar({
    get: () => useApp.getState().sidebarOff,
    set: (off) => useApp.getState().setSidebarOff(off),
    subscribe: (listener) => useApp.subscribe((state, before) => { if (state.sidebarOff !== before.sidebarOff) listener(state.sidebarOff); }),
  }), []);

  useEffect(() => {
    if (!remoteClient || spaceClient) return;
    const viewport = window.visualViewport;
    let pending = 0;
    const root = document.documentElement;
    const apply = () => {
      pending = 0;
      const place = phoneViewport({
        height: viewport?.height ?? innerHeight,
        offsetTop: viewport?.offsetTop ?? 0,
        innerHeight,
      });
      root.style.setProperty('--app-height', `${place.height}px`);
      root.style.setProperty('--app-top', `${place.top}px`);
      root.style.setProperty('--app-kb', `${place.keyboard}px`);
      root.classList.toggle('kb', innerHeight - (viewport?.height ?? innerHeight) > 150);
      root.classList.toggle('short', place.height < 440);
    };
    const resize = () => { if (!pending) pending = requestAnimationFrame(apply); };
    // iOS may report the closed keyboard late, with no event of its own.
    let late: ReturnType<typeof setTimeout> | undefined;
    const settle = () => { clearTimeout(late); late = setTimeout(resize, 350); };
    resize();
    viewport?.addEventListener('resize', resize);
    viewport?.addEventListener('scroll', resize);
    window.addEventListener('resize', resize);
    document.addEventListener('focusout', settle);
    return () => {
      cancelAnimationFrame(pending);
      clearTimeout(late);
      viewport?.removeEventListener('resize', resize);
      viewport?.removeEventListener('scroll', resize);
      window.removeEventListener('resize', resize);
      document.removeEventListener('focusout', settle);
      root.classList.remove('kb', 'short');
      for (const name of ['--app-height', '--app-top', '--app-kb']) root.style.removeProperty(name);
    };
  }, []);

  useEffect(() => {
    void useApp.getState().init();
    const onKey = (e: KeyboardEvent) => {
      if (isStopShortcut(e)) {
        const target = e.target instanceof Element ? e.target : null;
        const state = useApp.getState();
        const session = state.summaries.find((s) => s.id === state.activeId);
        if (!useSpaces.getState().activeId && state.view === 'session' && session && ['running', 'waiting_for_user', 'waiting_for_limit'].includes(session.state) && !target?.closest('.xterm, .bp-frame, .space-browser, [role="dialog"]')) {
          e.preventDefault();
          state.stop();
        }
        return;
      }
      const zoom = isDesktop ? scaleKey(e) : null;
      if (zoom !== null) {
        e.preventDefault();
        if (zoom === 0) setScale(1, true);
        else stepScale(zoom);
        return;
      }
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.code === 'KeyB') {
        const target = e.target instanceof Element ? e.target : null;
        const state = useApp.getState();
        // The terminal and embedded pages keep Ctrl+B for themselves.
        if (foldableNow.current && !target?.closest('.xterm, .bp-frame, .space-browser, [role="dialog"]')) {
          e.preventDefault();
          state.setSidebarOff(!state.sidebarOff);
        }
        return;
      }
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && !e.altKey && e.code === 'KeyA') {
        const target = e.target instanceof Element ? e.target : null;
        const queue = useAttention.getState();
        if (queue.open || !target?.closest('.xterm, .bp-frame, .space-browser, [role="dialog"]')) {
          e.preventDefault();
          queue.setOpen(!queue.open);
        }
        return;
      }
      if (useSpaces.getState().activeId) return;
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === 'KeyE' && explorerAvailable) {
        e.preventDefault();
        useApp.getState().setPanel(true, 'files');
      }
      if (!localControlsAvailable()) return;
      if ((e.ctrlKey || e.metaKey) && e.code === 'Backquote') {
        e.preventDefault();
        newTerminal(useApp.getState().setPanel, useApp.getState().projectPath);
      }
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && e.key.toLowerCase() === 'n' && useApp.getState().projectPath) {
        e.preventDefault();
        void useApp.getState().newSession();
      }
      // F2 renames the open session, unless a row of the list has the focus (that one is
      // renamed in place) or text is being typed.
      const target = e.target instanceof Element ? e.target : null;
      const typing = !!target?.closest('input, textarea, [contenteditable="true"], [data-sid]');
      const { activeId, view } = useApp.getState();
      if (e.key === 'F2' && !typing && activeId && view === 'session' && !remoteClient) {
        e.preventDefault();
        useApp.getState().startRename(activeId, 'head');
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  return (
    // A new language draws every string again: the whole tree gets a new key.
    <div className={cx('win nest', remoteClient && 'remote', spaceClient && 'space-embedded')} key={localeVersion}>
      {/* The title bar of the window: drags it, double click maximizes. */}
      <header className={cx('win-bar', isMac && isDesktop && 'mac')} data-tauri-drag-region>
        {foldable && <SidebarToggle />}
        <Mark />
        <span className="med t1">{t('app.name')}</span>
        {spaceId ? <><span className="t3">/</span><span>{spaceName}</span></> : <>
          {projectPath && <><span className="t3">/</span><span>{projectName(projectPath)}</span></>}
          {view === 'session' && title && <><span className="t3">/</span><span className="trunc">{title}</span></>}
        </>}
        <div className="win-ctl">
          {!remoteClient && view === 'session' && !spaceId && hasSession && <span className="panel-toggle"><IconButton small label={panelOpen ? t('panel.hide') : t('panel.show')} icon="panel-r" pressed={panelOpen} onClick={() => useApp.getState().setPanel(!panelOpen)} /></span>}
          {!remoteClient && spaceId && fullOffice && !showHostSettings && <span className="panel-toggle"><IconButton small label={spacePanel ? t('panel.hide') : t('panel.show')} icon="panel-r" pressed={spacePanel} onClick={() => setSpacePanel(spaceId, !spacePanel)} /></span>}
          <SpaceSwitcher />
          <LanguageSwitch />
          <IconButton small label={theme === 'dark' ? t('theme.toLight') : t('theme.toDark')} icon={theme === 'dark' ? 'sun' : 'moon'} onClick={toggleTheme} />
          {!remoteClient && !spaceClient && <IconButton small label={t('nav.settings')} icon="gear" onClick={() => { useApp.getState().setView('general'); setHostSettings(true); }} />}
          {ownControls && <span className="sep" aria-hidden="true" />}
          <WindowControls />
        </div>
      </header>
      {profiles.filter((p) => p.runtime_url && (visitedSpaces.includes(p.id) || p.id === office?.id)).map((p) => <div key={p.id} className="win-body one workspace-view workspace-runtime-host" hidden={p.id !== spaceId || showHostSettings}><SpaceRuntime space={p} /></div>)}
      {office && !fullOffice && !showHostSettings && <div className="win-body one workspace-view"><SpaceSetup space={office} /></div>}
      {view === 'welcome' && !spaceId ? (
        <div className="win-body one workspace-view" hidden={!!office}><Onboarding /></div>
      ) : (
        <div hidden={!!office && !showHostSettings} className={cx('win-body workspace-view', (view !== 'session' || !panelOpen) && 'two', mobileList && 'm-list', folded && 'side-off', folded && peek && 'side-peek')} style={{ ...(panelWidth && view === 'session' && panelOpen ? { '--rp-w': `${panelWidth}px` } : null), ...(sidebarWidth ? { '--sb-w': `${sidebarWidth}px` } : null) } as React.CSSProperties}>
          {view === 'session' || view === 'welcome' ? <><Sidebar /><Main />{panelOpen && <ContextPanel />}{folded && <SidebarEdge peek={peek} setPeek={setPeek} />}</> : <Suspense fallback={null}><SettingsNav view={view} /><Settings view={view} /></Suspense>}
        </div>
      )}
      <Toasts />
      <ScaleToast />
      <DeleteSessionDialog />
      <SpaceDialogs />
      <ArchiveDialog />
      <SignInDialog />
      {view !== 'welcome' && !remoteClient && <OrphanCopies />}
      {isDesktop && <MoveNotice />}
      <BudgetOverlay />
      {view !== 'welcome' && !remoteClient && <OrphanProcesses />}
      <HistoryDialogs />
      <AttentionQueue />
      <Tooltips />
      <Palette />
      <TaskEditorDialog />
      <ScopeDialog />
      <EngineOverlays />
      <Tray />
      <UpdateDialog />
      {showcaseTray && <TrayPreview />}
      {!spaceClient && <Splash />}
    </div>
  );
}
