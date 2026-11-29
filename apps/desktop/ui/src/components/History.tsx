// History and reliability in the feed: the menu of a message (edit, ask again, roll back),
// the branch switcher, rolling back with a short diff first, and search over the content
// of all sessions. Nothing here is on screen until asked for.
import { useEffect, useMemo, useRef, useState } from 'react';
import { create } from 'zustand';
import type { RewindMode, RewindPreview, SearchHit } from '../protocol/types';
import type { FeedItem } from '../state/reducer';
import { useActive, useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx, fmtClock } from '../lib/format';
import { insertIntoComposer } from '../lib/composerBus';
import { projectName } from '../lib/folder';
import { parseDiff } from '../protocol/tools';
import { DiffLines } from './blocks';
import { Icon, IconButton, Menu, Modal } from './ui';

type Message = Extract<FeedItem, { type: 'user' } | { type: 'assistant' }>;

interface HistoryUi {
  /** The user message being edited in place. */
  editing: string | null;
  rewind: { sessionId: string; messageId: string; mode?: RewindMode } | null;
  search: string | null;
  /** A message to bring into view once its session is drawn. */
  jump: { sessionId: string; messageId: string; callId: string | null } | null;
  edit(id: string | null): void;
  openRewind(messageId: string, mode?: RewindMode): void;
  openSearch(query?: string): void;
  close(): void;
}

export const useHistoryUi = create<HistoryUi>((set) => ({
  editing: null,
  rewind: null,
  search: null,
  jump: null,
  edit: (editing) => set({ editing }),
  openRewind: (messageId, mode) => {
    const sessionId = useApp.getState().activeId;
    if (sessionId) set({ rewind: { sessionId, messageId, mode } });
  },
  openSearch: (query = '') => set({ search: query }),
  close: () => set({ rewind: null, search: null }),
}));

const fail = (e: unknown) => useApp.getState().fail(e);

/** The open session's id, and whether a turn runs in it. */
function useTurn() {
  const sessionId = useApp((s) => s.activeId);
  const busy = useActive((s) => s.busy);
  return { sessionId, busy: !!busy };
}

/** `< 2/3 >` next to the first message of a branch, when there is more than one. */
export function BranchSwitch({ id }: { id: string }) {
  const forks = useActive((s) => s.forks);
  const { sessionId, busy } = useTurn();
  const fork = forks?.find((f) => f.first_id === id && f.count > 1);
  if (!fork || !sessionId) return null;
  const go = (index: number) => {
    void transport.request({ type: 'SwitchBranch', session_id: sessionId, anchor: fork.anchor, index }).catch(fail);
  };
  return (
    <span className="branch-sw" role="group" aria-label={t('branch.label')}>
      <IconButton small label={t('branch.previous')} icon="left" disabled={busy || fork.active === 0} onClick={() => go(fork.active - 1)} />
      <span className="xs t2 tnum">{t('branch.position', { n: fork.active + 1, count: fork.count })}</span>
      <IconButton small label={t('branch.next')} icon="right" disabled={busy || fork.active + 1 >= fork.count} onClick={() => go(fork.active + 1)} />
    </span>
  );
}

/** The quiet menu of a message, shown on hover and focus. */
export function MessageActions({ item }: { item: Message }) {
  const { sessionId, busy } = useTurn();
  const { edit, openRewind } = useHistoryUi.getState();
  if (!sessionId || (item.type === 'assistant' && item.streaming)) return null;
  const retry = () => void transport.request({ type: 'RetryMessage', session_id: sessionId, message_id: item.id }).catch(fail);
  return (
    <span className="msg-acts">
      <BranchSwitch id={item.id} />
      <Menu
        side="bottom"
        trigger={(tp) => (
          <button type="button" className="rbtn msg-more" aria-label={t('msg.menu')} data-tip={t('msg.menu')} {...tp}>
            <Icon name="dots" size="sm" />
          </button>
        )}
      >
        {(close) =>
          item.type === 'user' ? (
            <>
              <button type="button" role="menuitem" className="mi" disabled={busy} onClick={() => { close(); edit(item.id); }}>
                <Icon name="pencil" size="sm" /><span className="trunc">{t('msg.edit')}</span>
              </button>
              <button type="button" role="menuitem" className="mi" disabled={busy} onClick={() => { close(); retry(); }}>
                <Icon name="refresh" size="sm" /><span className="trunc">{t('msg.retry')}</span>
              </button>
              <button type="button" role="menuitem" className="mi" disabled={busy} onClick={() => { close(); openRewind(item.id); }}>
                <Icon name="undo" size="sm" /><span className="trunc">{t('msg.rewind')}</span>
              </button>
            </>
          ) : (
            <button type="button" role="menuitem" className="mi" disabled={busy} onClick={() => { close(); retry(); }}>
              <Icon name="refresh" size="sm" /><span className="trunc">{t('msg.retry')}</span>
            </button>
          )
        }
      </Menu>
    </span>
  );
}

/** Editing a sent message in place. The old version stays as a branch. */
export function EditMessage({ id, text }: { id: string; text: string }) {
  const sessionId = useApp((s) => s.activeId);
  const [value, setValue] = useState(text);
  const [files, setFiles] = useState<RewindPreview | null>(null);
  const [withCode, setWithCode] = useState(false);
  const [busy, setBusy] = useState(false);
  /** Files were changed by hand: the first click warns, the second overwrites. */
  const [warned, setWarned] = useState(false);
  const area = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    area.current?.focus();
    area.current?.setSelectionRange(text.length, text.length);
    if (sessionId) transport.request({ type: 'GetRewindPreview', session_id: sessionId, message_id: id }).then((r) => setFiles(r.preview), () => undefined);
  }, [id, sessionId, text]);
  const done = () => useHistoryUi.getState().edit(null);
  const handEdited = files?.files.some((f) => f.changed_by_hand) ?? false;
  const send = async () => {
    if (!sessionId || !value.trim()) return;
    setBusy(true);
    try {
      if (withCode && files?.files.length) {
        if (handEdited && !warned) {
          setWarned(true);
          setBusy(false);
          return;
        }
        await transport.request({ type: 'Rewind', session_id: sessionId, message_id: id, mode: 'code', force: handEdited });
      }
      await transport.request({ type: 'EditMessage', session_id: sessionId, message_id: id, text: value });
      done();
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  return (
    <div className="msg-edit nest">
      <textarea
        ref={area}
        className="input"
        aria-label={t('msg.edit')}
        rows={Math.min(10, Math.max(2, value.split('\n').length))}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Escape') done();
          if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) void send();
        }}
      />
      {warned && (
        <div className="alert warn" role="alert">
          <Icon name="alert" size="sm" />
          <span>{t('rewind.confirmHand')}</span>
        </div>
      )}
      <div className="msg-edit-f">
        {files && files.files.length > 0 ? (
          <label className="row gap-1 xs t2">
            <input type="checkbox" checked={withCode} onChange={(e) => { setWithCode(e.target.checked); setWarned(false); }} />
            <span>{t('msg.editWithCode', { count: files.files.length })}</span>
          </label>
        ) : (
          <span className="xs t3">{t('msg.editNote')}</span>
        )}
        <span className="grow" />
        <button type="button" className="btn btn-ghost btn-sm" onClick={done}>{t('common.cancel')}</button>
        <button type="button" className="btn btn-primary btn-sm" disabled={busy || !value.trim()} onClick={() => void send()}>{busy && <span className="spin" />}{t('msg.editSend')}</button>
      </div>
    </div>
  );
}

const MODES: { id: RewindMode; label: 'rewind.both' | 'rewind.code' | 'rewind.conversation' }[] = [
  { id: 'both', label: 'rewind.both' },
  { id: 'code', label: 'rewind.code' },
  { id: 'conversation', label: 'rewind.conversation' },
];

/** Rolling back to a message: what changes first, then code, conversation or both. */
function RewindDialog({ sessionId, messageId, initial }: { sessionId: string; messageId: string; initial?: RewindMode }) {
  const close = useHistoryUi((s) => s.close);
  const [preview, setPreview] = useState<RewindPreview | null>(null);
  const [mode, setMode] = useState<RewindMode>(initial ?? 'both');
  const [open, setOpen] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    transport.request({ type: 'GetRewindPreview', session_id: sessionId, message_id: messageId }).then(
      (r) => {
        setPreview(r.preview);
        if (!initial && !r.preview.files.length) setMode('conversation');
      },
      (e) => {
        fail(e);
        close();
      },
    );
  }, [sessionId, messageId, initial, close]);
  const files = preview?.files ?? [];
  const hand = files.filter((f) => f.changed_by_hand);
  const touchesCode = mode !== 'conversation';
  const run = async () => {
    setBusy(true);
    try {
      const r = await transport.request({ type: 'Rewind', session_id: sessionId, message_id: messageId, mode, force: touchesCode && hand.length > 0 });
      if (mode !== 'code') insertIntoComposer(r.text, 'replace');
      close();
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  return (
    <Modal
      title={t('rewind.title')}
      onClose={close}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={close}>{t('common.cancel')}</button>
          <button type="button" className={cx('btn btn-sm', touchesCode && hand.length ? 'btn-danger' : 'btn-primary')} disabled={busy || !preview} onClick={() => void run()}>
            {busy && <span className="spin" />}
            {touchesCode && hand.length ? t('rewind.overwrite') : t('rewind.go')}
          </button>
        </>
      }
    >
      <div className="stack rewind">
        <div className="seg" role="radiogroup" aria-label={t('rewind.what')}>
          {MODES.map((m) => (
            <button key={m.id} type="button" role="radio" aria-checked={mode === m.id} className={cx(mode === m.id && 'on')} onClick={() => setMode(m.id)}>{t(m.label)}</button>
          ))}
        </div>
        {!preview ? (
          <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>
        ) : (
          <>
            {mode !== 'code' && <p className="xs t2">{t('rewind.conversationNote', { count: preview.messages })}</p>}
            {touchesCode && (files.length ? (
              <>
                {hand.length > 0 && (
                  <div className="alert warn" role="alert">
                    <Icon name="alert" size="sm" />
                    <span>{t('rewind.handWarning', { count: hand.length })}</span>
                  </div>
                )}
                <ul className="rewind-files">
                  {files.map((f) => (
                    <li key={f.path} className={cx('rewind-file', open === f.path && 'open')}>
                      <button type="button" className="rewind-row" aria-expanded={open === f.path} onClick={() => setOpen(open === f.path ? null : f.path)}>
                        <Icon name={open === f.path ? 'down' : 'right'} size="xs" />
                        <span className="trunc mono">{f.path}</span>
                        {f.changed_by_hand && <span className="badge wait">{t('rewind.byHand')}</span>}
                        {f.too_large && <span className="badge">{t('rewind.tooLarge')}</span>}
                        <span className="end xs tnum">
                          {f.change === 'deleted' ? t('rewind.deletes') : f.change === 'added' ? t('rewind.restores') : <><span className="add">+{f.added}</span> <span className="del">-{f.removed}</span></>}
                        </span>
                      </button>
                      {open === f.path && f.diff && <div className="diff mono"><DiffLines lines={parseDiff(f.diff).lines} /></div>}
                    </li>
                  ))}
                </ul>
                <p className="xs t3">{t('rewind.shellNote')}</p>
              </>
            ) : (
              <p className="xs t2">{t('rewind.noFiles')}</p>
            ))}
          </>
        )}
      </div>
    </Modal>
  );
}

const DAY = 86_400_000;
const PERIODS = [
  { id: 'any', days: 0, label: 'search.anyTime' },
  { id: 'day', days: 1, label: 'search.day' },
  { id: 'week', days: 7, label: 'search.week' },
  { id: 'month', days: 30, label: 'search.month' },
] as const;

/** A snippet with the matched parts marked, as the core sends it. */
function Snippet({ text }: { text: string }) {
  // Every odd part, between a start and an end mark, is a match.
  const parts = text.split('\u0001').flatMap((p, i) => (i === 0 ? [p] : p.split('\u0002')));
  return (
    <span className="search-snip">
      {parts.map((p, i) => (i % 2 ? <mark key={i}>{p}</mark> : p))}
    </span>
  );
}

/** Search over what was said and done in every session. */
function SearchDialog({ initial }: { initial: string }) {
  const close = useHistoryUi((s) => s.close);
  const projects = useApp((s) => s.projects);
  const current = useApp((s) => s.projectPath);
  const summaries = useApp((s) => s.summaries);
  const [text, setText] = useState(initial);
  const [project, setProject] = useState<string>('');
  const [engine, setEngine] = useState<string>('');
  const [period, setPeriod] = useState<(typeof PERIODS)[number]['id']>('any');
  const [hits, setHits] = useState<SearchHit[] | null>(null);
  const [indexing, setIndexing] = useState(false);
  const engines = useMemo(() => {
    const seen = new Map<string, string>();
    for (const s of summaries) if (s.engine.kind === 'agent' && s.engine.agent_id) seen.set(s.engine.agent_id, s.engine.agent_name ?? s.engine.agent_id);
    return [...seen];
  }, [summaries]);
  useEffect(() => {
    if (!text.trim()) return;
    let live = true;
    const days = PERIODS.find((p) => p.id === period)!.days;
    const timer = setTimeout(() => {
      transport
        .request({ type: 'SearchSessions', query: { text, project_path: project || null, engine: engine || null, from: days ? Date.now() - days * DAY : null, to: null, limit: 50 } })
        .then((r) => {
          if (!live) return;
          setHits(r.hits);
          setIndexing(r.indexing);
        }, fail);
    }, 180);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [text, project, engine, period]);
  const go = (hit: SearchHit) => {
    close();
    useHistoryUi.setState({ jump: { sessionId: hit.session_id, messageId: hit.message_id, callId: hit.call_id ?? null } });
    const app = useApp.getState();
    if (app.projectPath !== hit.project_path) app.setProject(hit.project_path);
    void app.open(hit.session_id);
  };
  return (
    <Modal title={t('search.title')} onClose={close}>
      <div className="stack search">
        <span className="in-wrap">
          <Icon name="search" size="sm" />
          <input className="input" autoFocus aria-label={t('search.placeholder')} placeholder={t('search.placeholder')} value={text} onChange={(e) => setText(e.target.value)} />
        </span>
        <div className="row gap-1 wrap search-filters">
          <select className="pill-select" aria-label={t('search.project')} value={project} onChange={(e) => setProject(e.target.value)}>
            <option value="">{t('search.allProjects')}</option>
            {projects.map((p) => <option key={p} value={p}>{projectName(p)}{p === current ? ` · ${t('search.current')}` : ''}</option>)}
          </select>
          <select className="pill-select" aria-label={t('search.engine')} value={engine} onChange={(e) => setEngine(e.target.value)}>
            <option value="">{t('search.allEngines')}</option>
            <option value="henia">{t('sessions.engineHenia')}</option>
            {engines.map(([id, name]) => <option key={id} value={id}>{name}</option>)}
          </select>
          <select className="pill-select" aria-label={t('search.when')} value={period} onChange={(e) => setPeriod(e.target.value as typeof period)}>
            {PERIODS.map((p) => <option key={p.id} value={p.id}>{t(p.label)}</option>)}
          </select>
        </div>
        {indexing && <p className="xs t3 row gap-1"><span className="spin" />{t('search.indexing')}</p>}
        {hits && text.trim() && (hits.length ? (
          <ul className="search-hits scroll" role="listbox" aria-label={t('search.results')}>
            {hits.map((h) => (
              <li key={`${h.session_id}:${h.message_id}`}>
                <button type="button" className="search-hit" onClick={() => go(h)}>
                  <span className="row gap-1 xs t2">
                    <b className="trunc t1">{h.title}</b>
                    <span className="trunc">{projectName(h.project_path)} · {h.engine}</span>
                    <span className="search-at tnum">{fmtClock(h.at)}</span>
                  </span>
                  <span className="row gap-1 sm">
                    <span className="badge">{t(h.role === 'user' ? 'search.you' : h.role === 'tool' ? 'search.tool' : 'search.model')}</span>
                    <Snippet text={h.snippet} />
                  </span>
                </button>
              </li>
            ))}
          </ul>
        ) : (
          <p className="t3 sm">{t('search.none')}</p>
        ))}
      </div>
    </Modal>
  );
}

/** Brings the message a search found into view and marks it for a moment. */
export function useJump(ready: boolean) {
  const jump = useHistoryUi((s) => s.jump);
  const activeId = useApp((s) => s.activeId);
  useEffect(() => {
    if (!jump || !ready || jump.sessionId !== activeId) return;
    const el =
      document.querySelector<HTMLElement>(`[data-mid="${CSS.escape(jump.messageId)}"]`) ??
      (jump.callId ? document.querySelector<HTMLElement>(`[data-calls~="${CSS.escape(jump.callId)}"]`) : null);
    useHistoryUi.setState({ jump: null });
    if (!el) return;
      for (let parent = el.parentElement; parent; parent = parent.parentElement) {
        if (parent instanceof HTMLDetailsElement) parent.open = true;
      }
    el.scrollIntoView({ block: 'center' });
    el.classList.add('found');
    setTimeout(() => el.classList.remove('found'), 1600);
  }, [jump, ready, activeId]);
}

/** The dialogs this file opens, mounted once. */
export function HistoryDialogs() {
  const rewind = useHistoryUi((s) => s.rewind);
  const search = useHistoryUi((s) => s.search);
  return (
    <>
      {rewind && <RewindDialog key={rewind.messageId} sessionId={rewind.sessionId} messageId={rewind.messageId} initial={rewind.mode} />}
      {search !== null && <SearchDialog initial={search} />}
    </>
  );
}
