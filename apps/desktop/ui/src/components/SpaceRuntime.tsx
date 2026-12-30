import { useSpacePanel, SPACE_PANEL_EVENT } from '../state/spacePanel';
import { SPACE_SESSION_EVENT, useAttention } from '../state/attention';
import { openLink, webLink } from '../lib/links';
import { spaceItems } from '../lib/attention';
import { useEffect, useRef, useState } from 'react';
import type { Space } from '@protocol/Space';
import { transport, remoteClient } from '../transport';
import { confirmPresence } from '../remote/presence';
import { useApp } from '../state/store';
import { useSpaces } from '../state/spaces';
import { useUpdates } from '../lib/updates';
import { lookOf, useAppearance, useBackground, useBubble } from '../lib/appearance';
import { paintFrames } from '../lib/theme';
import { t } from '../i18n';
import { Icon } from './ui';
import { diagnosticCode, recordDiagnostic, relayOfficeDiagnostics } from '../lib/diagnostics';

export const reconnectSpace = (id: string) => dispatchEvent(new CustomEvent('henia:space-reconnect', { detail: id }));

/** The device has no network at all, as the browser reports it. Unknown counts as online. */
const isOnline = () => typeof navigator === 'undefined' || navigator.onLine !== false;

/** Pauses between the attempts Henia makes by itself; the last one repeats. An attempt may
 * start a stopped module on the server, so they thin out. */
const PAUSES = [5, 15, 30, 60, 120, 300];
/** Errors that stay the same until a person changes something. */
const NEEDS_PERSON = /office_history_update_required|Connect the workspace runtime first|Enter the workspace connection key again|This workspace no longer exists/;

function requestId(data: string): number | null {
  try { const { id } = JSON.parse(data) as { id?: unknown }; return Number.isSafeInteger(id) ? (id as number) : null; } catch { return null; }
}

/** The trusted client has separate UI storage and no access to desktop commands. */
export function SpaceRuntime({ space }: { space: Space }) {
  const frame = useRef<HTMLIFrameElement>(null);
  const absoluteDeadline = useRef<number | null>(null);
  const [channel, setChannel] = useState(() => crypto.randomUUID());
  const [error, setError] = useState('');
  const [historyError, setHistoryError] = useState('');
  const [connected, setConnected] = useState(false);
  const [ready, setReady] = useState(false);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [online, setOnline] = useState(isOnline);
  const wasOffline = useRef(false);
  const attempts = useRef(0);
  const [again, setAgain] = useState(false);
  const currentSpace = useRef(space);
  useEffect(() => { currentSpace.current = space; }, [space]);
  useEffect(() => {
    const retry = (event: Event) => {
      if ((event as CustomEvent).detail !== space.id) return;
      recordDiagnostic({ area: 'office', action: 'retry', phase: 'begin', space_id: space.id });
      absoluteDeadline.current = null;
      setError(''); setHistoryError(''); setConnected(false); setReady(false); setLoadingSessions(false); setChannel(crypto.randomUUID());
    };
    addEventListener('henia:space-reconnect', retry);
    return () => removeEventListener('henia:space-reconnect', retry);
  }, [space.id]);
  useEffect(() => {
    const change = () => setOnline(isOnline());
    addEventListener('online', change); addEventListener('offline', change);
    return () => { removeEventListener('online', change); removeEventListener('offline', change); };
  }, []);
  // Back on the network while the workspace is not working: connect at once with a fresh
  // budget, instead of leaving the person on a screen that says nothing happens.
  useEffect(() => {
    if (!online) { wasOffline.current = true; return; }
    if (wasOffline.current && !ready) { wasOffline.current = false; reconnectSpace(space.id); }
    else if (ready) wasOffline.current = false;
  }, [online, ready, space.id]);
  const url = new URL(location.href);
  url.search = new URLSearchParams({ space: space.id, channel }).toString();
  url.hash = '';
  useEffect(() => {
    const note = (action: 'context' | 'open' | 'close' | 'ready' | 'retry' | 'timeout' | 'failure', code?: ReturnType<typeof diagnosticCode>, id?: string, close_code?: number) => recordDiagnostic({ area: 'office', action, phase: 'state', space_id: space.id, channel, ...(code ? { code } : {}), ...(id ? { connection_id: id } : {}), ...(close_code && close_code >= 1000 && close_code <= 4999 ? { close_code } : {}) });
    let connection: string | null = null;
    let live = true;
    let lastLook = '';
    const lookKey = () => { const look = lookOf(space.id); return JSON.stringify([look.theme, look.backgrounds, look.bubbles]); };
    let prepared: Promise<Space> | null = null;
    let failed = false;
    let contextReady = false;
    let confirming = false;
    let clientReady = false;
    let deadline: ReturnType<typeof setTimeout> | null = null;
    let next: ReturnType<typeof setTimeout> | null = null;
    const waiting = new Map<number, ReturnType<typeof setTimeout>>();
    const clearWaiting = () => { for (const timer of waiting.values()) clearTimeout(timer); waiting.clear(); };
    const post = (data: Record<string, unknown>) => frame.current?.contentWindow?.postMessage({ h: 'henia.space.v1', space_id: space.id, channel, ...data }, location.origin === 'null' ? '*' : location.origin);
    const clearDeadline = () => { if (deadline !== null) clearTimeout(deadline); deadline = null; };
    const closeRuntime = (id: string) => { void transport.request({ type: 'CloseSpaceRuntime', space_id: space.id, connection_id: id }).catch(() => {}); };
    // The workspace did not answer: the same as pressing Reconnect, after a pause.
    const unreachable = (error: unknown) => {
      fail(error);
      if (NEEDS_PERSON.test(String(error))) return;
      const pause = PAUSES[Math.min(attempts.current++, PAUSES.length - 1)];
      setAgain(true);
      next = setTimeout(() => { if (live) reconnectSpace(space.id); }, pause * 1000);
    };
    const working = () => { clearDeadline(); absoluteDeadline.current = null; attempts.current = 0; setReady(true); setError(''); };
    const fail = (error: unknown, code = 1008) => {
      note('failure', diagnosticCode(error), connection ?? undefined, code);
      failed = true;
      clearDeadline(); clearWaiting();
      const id = connection;
      connection = null;
      setConnected(false); setReady(false); setAgain(false); setError(String(error));
      if (id) { post({ type: 'closed', connection_id: id, code }); closeRuntime(id); }
    };
    const closed = (id: string, error: unknown, code = 1006) => {
      if (connection !== id) return;
      if (!live) return;
      note('close', code === 1006 ? 'connection_lost' : code === 1008 ? 'policy' : 'other', id, code);
      if (!clientReady && code === 1006) {
        if (absoluteDeadline.current !== null && Date.now() >= absoluteDeadline.current) { unreachable(t('space.loadingTimedOut')); return; }
        // До первого ready меняется только child realm; persisted UI storage сохраняется.
        failed = true;
        connection = null;
        clearDeadline(); clearWaiting();
        setConnected(false); setReady(false); setLoadingSessions(false); setHistoryError(''); setError('');
        post({ type: 'closed', connection_id: id, code }); closeRuntime(id);
        setChannel(crypto.randomUUID());
        note('retry', 'connection_lost', id);
        return;
      }
      if (!clientReady || code !== 1006) { fail(error, code); return; }
      connection = null;
      clearWaiting();
      setConnected(false);
      setReady(false);
      setError(String(error));
      armDeadline();
      post({ type: 'closed', connection_id: id, code }); closeRuntime(id);
    };
    // Один общий budget на startup/recovery; progress и новые socket IDs его не продлевают.
    const armDeadline = () => {
      if (deadline !== null) return;
      absoluteDeadline.current ??= Date.now() + 60_000;
      deadline = setTimeout(() => { if (live && !failed) { note('timeout', 'timeout'); unreachable(t('space.loadingTimedOut')); } }, Math.max(0, absoluteDeadline.current - Date.now()));
    };
    armDeadline();
    // No network at all: stop at once instead of reloading the frame until the budget ends.
    // The screen then says so, and coming back online connects again by itself.
    const noNetwork = () => { if (live && !failed && !clientReady && !isOnline()) fail(t('space.offlineTitle')); };
    addEventListener('offline', noNetwork);
    noNetwork();
    // The host socket owns the Office channel. Its loss may prevent the final
    // SpaceCoreClosed event from arriving, so the frame must not remain falsely OPEN.
    let hostLost = false;
    const hostState = transport.onState((state) => {
      if (!live) return;
      if (state !== 'open' && connection && !failed) {
        hostLost = true;
        const id = connection;
        closed(id, t('space.connectionClosed'));
      } else if (state === 'open' && hostLost) {
        // SpaceSocket retries its channel; the same embedded transport then resyncs
        // its snapshot. Keep the frame and its in-memory phone drafts intact.
        hostLost = false;
      }
    });
    const unsubscribe = transport.subscribe((_, event) => {
      // The module has just replaced itself: a window that gave up meanwhile connects again.
      if (event.type === 'SpaceRuntimeUpdateChanged' && event.space_id === space.id && event.update.state === 'updated' && failed) { reconnectSpace(space.id); return; }
      if ((event.type !== 'SpaceCoreMessage' && event.type !== 'SpaceCoreClosed') || event.space_id !== space.id || event.connection_id !== connection) return;
      if (failed) return;
      if (event.type === 'SpaceCoreMessage') {
        setConnected(true);
        try {
          const message = JSON.parse(event.data) as { kind: string };
          if (clientReady && message.kind === 'hello') working();
        } catch { /* The embedded protocol client reports malformed replies. */ }
        if (!clientReady) {
          try {
            const message = JSON.parse(event.data) as { kind: string; id: number };
            if (message.kind === 'response') { clearTimeout(waiting.get(message.id)); waiting.delete(message.id); }
          } catch { /* The embedded protocol client reports malformed replies. */ }
        }
      } else { closed(connection!, `${t('space.connectionClosed')} (WebSocket ${event.code})`, event.code); return; }
      post({ type: 'data', connection_id: connection, data: event.data });
    });
    const receive = (event: MessageEvent) => {
      const data = event.data;
      if (event.source !== frame.current?.contentWindow || event.origin !== location.origin || data?.h !== 'henia.space.v1' || data.space_id !== space.id || data.channel !== channel) return;
      if (data.type === 'diagnostics') { relayOfficeDiagnostics(data.entries, space.id, channel); return; }
      if (data.type === 'startup-failed') {
        if (!failed && !clientReady) fail(typeof data.error === 'string' ? data.error.slice(0, 2000) : t('space.connectionClosed'));
        return;
      }
      if (data.type === 'startup-stage') { if (!failed && !clientReady) setLoadingSessions(data.stage === 'load'); return; }
      if (data.type === 'ready') { if (!failed && !clientReady && connection) { note('ready', 'ok', connection); clientReady = true; clearWaiting(); working(); } return; }
      if (remoteClient && data.type === 'presence' && typeof data.id === 'string' && /^[a-f0-9-]{36}$/i.test(data.id)) {
        if (confirming) { post({ type: 'presence', id: data.id, ok: false }); return; }
        confirming = true;
        void confirmPresence().then((ok) => { if (live) post({ type: 'presence', id: data.id, ok }); }, () => { if (live) post({ type: 'presence', id: data.id, ok: false }); }).finally(() => { confirming = false; });
        return;
      }
      if (data.type === 'context') {
        if (prepared || failed) return;
        note('context');
        prepared = transport.request({ type: 'OpenSpace', space_id: space.id }).then(() => {
          if (!live || failed) throw new Error('The workspace startup was closed.');
          return transport.request({ type: 'RefreshSpace', space_id: space.id });
        }).then(({ space: ready }) => {
          if (live && !failed) { currentSpace.current = ready; useSpaces.getState().replace(ready); }
          return ready;
        });
        void prepared.then((space) => {
          if (!live || failed) return;
          contextReady = true;
          const projectId = useSpaces.getState().projectId;
          post({ type: 'context', projects: space.projects.map((p) => p.path), projectPath: space.projects.find((p) => p.id === projectId)?.path ?? space.projects[0]?.path ?? '', theme: lookOf(space.id).theme, backgrounds: lookOf(space.id).backgrounds, bubbles: lookOf(space.id).bubbles, sidebarOff: useApp.getState().sidebarOff === true, locale: localStorage.getItem('henia.locale') });
          lastLook = lookKey();
          post({ type: 'update', view: useUpdates.getState().view });
          void history();
        }).catch((e) => { if (live && !failed) unreachable(e); });
        return;
      }
      // The shell updates Henia whatever workspace is open: the client never has to leave it.
      if (data.type === 'update') {
        if (remoteClient) return;
        if (useUpdates.getState().view?.ready) useUpdates.getState().ask(true);
        return;
      }
      if (data.type === 'update-check') {
        if (!remoteClient) useUpdates.getState().check();
        return;
      }
      if (data.type === 'update-settings') {
        if (!remoteClient && (data.channel === 'stable' || data.channel === 'beta') && typeof data.auto === 'boolean') useUpdates.getState().setSettings(data.channel, data.auto);
        return;
      }
      // A link in the space opens in the browser of this computer, not on the server.
      if (data.type === 'link') {
        const url = webLink(data.url);
        if (url && !remoteClient) void openLink(url).catch(() => undefined);
        return;
      }
      // The page's own theme button: it changes the look of the space on screen, which is this one.
      if (data.type === 'theme' && (data.theme === 'dark' || data.theme === 'light')) {
        if (useSpaces.getState().activeId === space.id) useApp.getState().setTheme(data.theme);
        return;
      }
      // The page folds its own session list (its shortcut): the shell keeps the one shared value.
      if (data.type === 'sidebar' && typeof data.off === 'boolean') {
        if (useApp.getState().sidebarOff !== data.off) useApp.getState().setSidebarOff(data.off);
        return;
      }
      // The page opened or closed its context panel: the title bar button shows it.
      if (data.type === 'panel' && typeof data.open === 'boolean') {
        useSpacePanel.setState((s) => ({ open: { ...s.open, [space.id]: data.open } }));
        return;
      }
      // What waits for the user in this space: listed in the queue of the shell.
      if (data.type === 'attention') {
        const items = spaceItems(data.items);
        useAttention.setState((s) => ({ spaces: { ...s.spaces, [space.id]: items } }));
        return;
      }
      if (data.type === 'project') {
        const project = currentSpace.current.projects.find((p) => p.path === data.path);
        if (project) useSpaces.setState({ projectId: project.id });
        return;
      }
      if (data.type === 'files' && typeof data.id === 'string' && /^[a-f0-9-]{36}$/i.test(data.id)) {
        if (!currentSpace.current.projects.some((p) => p.path === data.project) || typeof data.path !== 'string' || typeof data.read !== 'boolean') {
          post({ type: 'files', id: data.id, error: 'Choose an authorized Office project.' });
          return;
        }
        void transport.request({ type: 'SpaceFiles', space_id: space.id, project_path: data.project, path: data.path, read: data.read }).then(
          ({ data: result }) => { if (live) post({ type: 'files', id: data.id, result: JSON.parse(result) }); },
          (error: unknown) => { if (live) post({ type: 'files', id: data.id, error: String(error) }); },
        ).catch((error: unknown) => { if (live) post({ type: 'files', id: data.id, error: String(error) }); });
        return;
      }
      if (data.type === 'edit' && typeof data.id === 'string' && /^[a-f0-9-]{36}$/i.test(data.id)) {
        const reply = (value: Record<string, unknown>) => { if (live) post({ type: 'edit', id: data.id, ...value }); };
        if (remoteClient) { reply({ error: 'Editing files is available only in Henia on the computer.' }); return; }
        if (!currentSpace.current.projects.some((p) => p.path === data.project) || typeof data.path !== 'string' || !['list', 'read', 'write', 'mkdir'].includes(data.action)
          || (data.data !== undefined && typeof data.data !== 'string') || (data.expected_hash !== undefined && typeof data.expected_hash !== 'string') || typeof data.create !== 'boolean') {
          reply({ error: 'Choose an authorized Office project.' });
          return;
        }
        void transport.request({ type: 'SpaceEdit', space_id: space.id, project_path: data.project, action: data.action, path: data.path, data: data.data ?? null, expected_hash: data.expected_hash ?? null, create: data.create }).then(
          ({ data: result }) => reply({ result: JSON.parse(result) }),
          (error: unknown) => reply({ error: String(error) }),
        ).catch((error: unknown) => reply({ error: String(error) }));
        return;
      }
      const id: unknown = data.connection_id;
      if (typeof id !== 'string' || !/^[a-f0-9-]{36}$/i.test(id)) return;
      if (data.type === 'open' && id !== connection) {
        if (failed) {
          queueMicrotask(() => { if (live && failed) post({ type: 'closed', connection_id: id, code: 1008 }); });
          return;
        }
        if (hostLost) return;
        connection = id; if (!clientReady) setError('');
        note('open', undefined, id);
        void transport.request({ type: 'OpenSpaceRuntime', space_id: space.id, connection_id: id }).then(() => {
          if (!live || connection !== id || failed) closeRuntime(id);
        }).catch((e) => {
          if (!live || connection !== id || failed) closeRuntime(id);
          // A page that has worked keeps its place and tries again until the budget ends.
          else if (clientReady && !NEEDS_PERSON.test(String(e))) closed(id, e);
          else unreachable(e);
        });
      } else if (data.type === 'send' && id === connection && typeof data.data === 'string' && data.data.length <= 48 << 20) {
        if (failed) return;
        if (!clientReady) {
          try {
            const message = JSON.parse(data.data) as { id: number };
            if (Number.isSafeInteger(message.id)) waiting.set(message.id, setTimeout(() => { if (live && connection === id) fail(t('space.loadingTimedOut')); }, 60000));
          } catch { /* The core validates each command. */ }
        }
        const sent: string = data.data;
        void transport.request({ type: 'SpaceCoreSend', space_id: space.id, connection_id: id, data: sent }).catch((e) => {
          if (!live || connection !== id || failed) return;
          // A command the computer does not let a phone run is that command's answer, not a
          // broken connection: the page gets the refusal and the workspace stays open.
          const refused = remoteClient && String(e).includes('Not allowed') ? requestId(sent) : null;
          if (refused === null) { fail(e); return; }
          clearTimeout(waiting.get(refused)); waiting.delete(refused);
          post({ type: 'data', connection_id: id, data: JSON.stringify({ kind: 'response', id: refused, result: null, error: e instanceof Error ? e.message : String(e) }) });
        });
      } else if (data.type === 'close' && id === connection) {
        connection = null;
        closeRuntime(id);
      }
    };
    let refreshing = false;
    const history = async () => {
      if (!contextReady || failed || refreshing || currentSpace.current.adapter !== 'web_platform') return;
      refreshing = true;
      const historyConnection = connection;
      try {
        try {
          const { space: updated } = await transport.request({ type: 'RefreshSpaceProjects', space_id: space.id }, { timeoutMs: 10000 });
          if (!live || failed || connection !== historyConnection) return;
          currentSpace.current = updated;
          useSpaces.getState().replace(updated);
        } catch { /* A catalog failure must not interrupt the active conversation. */ }
        if (!live || failed || connection !== historyConnection) return;
        const { sessions } = await transport.request({ type: 'ListSpaceSessions', space_id: space.id });
        if (!live || failed || connection !== historyConnection) return;
        setHistoryError('');
        if (useSpaces.getState().activeId === space.id) {
          useSpaces.setState({ sessions });
          useSpaces.getState().replace({ ...currentSpace.current, connected: true });
        }
        post({ type: 'history', sessions: remoteClient ? [] : sessions, projects: currentSpace.current.projects });
      } catch (e) { if (live && !failed && connection === historyConnection) setHistoryError(String(e)); }
      finally { refreshing = false; }
    };
    const timer = setInterval(() => void history(), 30000);
    const visible = () => { if (document.visibilityState === 'visible') void history(); };
    document.addEventListener('visibilitychange', visible);
    const updates = useUpdates.subscribe((s) => post({ type: 'update', view: s.view }));
    // The page follows the look this space has: the shared one, or its own when spaces are told apart.
    const postLook = () => {
      const key = lookKey();
      if (key !== lastLook) {
        lastLook = key;
        const look = lookOf(space.id);
        post({ type: 'background', backgrounds: look.backgrounds, bubbles: look.bubbles });
        post({ type: 'theme', theme: look.theme });
      }
      paintFrames();
    };
    const appearance = [useApp.subscribe((state, previous) => {
      postLook();
      if (state.sidebarOff !== previous.sidebarOff) post({ type: 'sidebar', off: state.sidebarOff });
    }), useAppearance.subscribe(postLook), useBackground.subscribe(postLook), useBubble.subscribe(postLook)];
    addEventListener('message', receive);
    const askPanel = (event: Event) => {
      const detail = (event as CustomEvent<{ id?: string; open?: boolean }>).detail;
      if (detail?.id === space.id) post({ type: 'panel', open: detail.open === true });
    };
    addEventListener(SPACE_PANEL_EVENT, askPanel);
    const askSession = (event: Event) => {
      const detail = (event as CustomEvent<{ id: string; sessionId: string }>).detail;
      if (detail?.id !== space.id) return;
      frame.current?.contentWindow?.focus();
      post({ type: 'session', session_id: detail.sessionId });
    };
    addEventListener(SPACE_SESSION_EVENT, askSession);
    return () => {
      live = false; clearInterval(timer); updates(); appearance.forEach((stop) => stop());
      removeEventListener('offline', noNetwork);
      document.removeEventListener('visibilitychange', visible);
      clearWaiting(); clearDeadline();
      if (next !== null) clearTimeout(next);
      removeEventListener('message', receive); removeEventListener(SPACE_PANEL_EVENT, askPanel); removeEventListener(SPACE_SESSION_EVENT, askSession); unsubscribe();
      useAttention.setState((s) => { const spaces = { ...s.spaces }; delete spaces[space.id]; return { spaces }; }); hostState();
      if (connection) void transport.request({ type: 'CloseSpaceRuntime', space_id: space.id, connection_id: connection }).catch(() => {});
    };
  }, [space.id, channel]);
  return <main className="space-runtime">
    {(!ready || error) && !online && <section className="space-runtime-state" role="status">
      <div className="empty island nest">
        <span className="ic"><Icon name="offline" /></span>
        <h2>{t('space.offlineTitle')}</h2>
        <p>{t('space.offlineText', { name: space.name })}</p>
      </div>
    </section>}
    {(!ready || error) && online && <section className="space-runtime-state" role={error ? 'alert' : 'status'} aria-busy={!error}>
      <div className="empty island nest">
        <span className="ic"><Icon name={error ? 'offline' : 'globe'} /></span>
        <h2>{t(error ? 'space.connectionFailedTitle' : loadingSessions ? 'space.loadingSessionsTitle' : 'space.connectingTitle')}</h2>
        <p>{error.includes(t('core.notDelivered')) ? t('core.notDelivered') : error.includes('office_history_update_required') ? t('feed.historyUpdateRequired') : t(error ? (again ? 'space.connectionAgainText' : 'space.connectionFailedText') : loadingSessions ? 'space.loadingSessionsText' : 'space.connectingText', { name: space.name })}</p>
        {error ? <>
          <button type="button" className="btn btn-primary btn-lg" onClick={() => reconnectSpace(space.id)}>{t('space.retryConnection')}</button>
          {!remoteClient && <button type="button" className="btn btn-ghost" onClick={() => useSpaces.setState({ dialogId: space.id })}>{t('space.connection')}</button>}
          <details className="space-runtime-details"><summary>{t('space.connectionDetails')}</summary><p className="xs mono">{error}</p></details>
        </> : <span className="spin" />}
      </div>
    </section>}
    {ready && connected && !error && historyError && <details className="space-runtime-history island"><summary>{t('space.historyUnavailable')}</summary><p className="xs mono">{historyError}</p></details>}
    <iframe ref={frame} data-space={space.id} title={space.name} src={url.href} hidden={!ready || !!error} />
  </main>;
}
