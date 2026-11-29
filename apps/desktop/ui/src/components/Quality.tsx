// The quality tools in the feed and the panel: a visual baseline and comparison with a
// before and after slider, the app's log, the one quiet line of the checks before a turn
// ends, the badge of new errors in the open app, and the board the sessions share.
import { useEffect, useMemo, useState } from 'react';
import type { AppLogEntry } from '@protocol/AppLogEntry';
import type { BoardView } from '@protocol/BoardView';
import type { GateCheck } from '@protocol/GateCheck';
import type { VisualScreen } from '@protocol/VisualScreen';
import type { VisualState } from '@protocol/VisualState';
import type { ToolResult } from '../protocol/types';
import type { FeedItem } from '../state/reducer';
import { t, type Key } from '../i18n';
import { cx, fmtAgo, fmtDuration } from '../lib/format';
import { useImage } from '../lib/files';
import { useActive, useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { Icon, IconButton, Modal } from './ui';
import { UiCheckCard } from './Widgets';

type Visual = Extract<ToolResult, { kind: 'visual' }>;
type Logs = Extract<ToolResult, { kind: 'app_logs' }>;

const pct = (part: number, whole: number) => `${(part / whole) * 100}%`;

function Pic({ path, alt }: { path: string; alt: string }) {
  const url = useImage(path);
  if (url === undefined) return <span className="pic skel" />;
  if (url === null) return <span className="pic pic-none"><Icon name="image" /></span>;
  return <img className="pic" src={url} alt={alt} draggable={false} />;
}

// ---------- Visual baseline and comparison ----------

const STATE: Record<VisualState, { key: Key; cls: string }> = {
  new: { key: 'visual.state.new', cls: 'new' },
  same: { key: 'visual.state.same', cls: 'same' },
  changed: { key: 'visual.state.changed', cls: 'changed' },
  failed: { key: 'visual.state.failed', cls: 'failed' },
};

/** Before and after on top of each other, cut where the handle is. */
function Slider({ screen, on }: { screen: VisualScreen; on: number | null }) {
  const [split, setSplit] = useState(50);
  const { width, height } = screen.target;
  if (!screen.baseline_path || !screen.current_path) return null;
  return (
    <div className="vis-slider" style={{ aspectRatio: `${width} / ${height}` }}>
      <Pic path={screen.baseline_path} alt={t('visual.before')} />
      <span className="vis-after" style={{ clipPath: `inset(0 0 0 ${split}%)` }}>
        <Pic path={screen.current_path} alt={t('visual.after')} />
        {screen.regions.map((r, i) => (
          <i key={i} className={cx('find-box bad', on === i && 'on')} style={{ left: pct(r.rect.x, width), top: pct(r.rect.y, height), width: pct(r.rect.width, width), height: pct(r.rect.height, height) }} />
        ))}
      </span>
      <i className="vis-handle" style={{ insetInlineStart: `${split}%` }} />
      <span className="vis-tag vis-tag-b">{t('visual.before')}</span>
      <span className="vis-tag vis-tag-a">{t('visual.after')}</span>
      <input type="range" className="vis-range" min={0} max={100} value={split} aria-label={t('visual.slider')} onChange={(e) => setSplit(Number(e.target.value))} />
    </div>
  );
}

/**
 * What `visual_baseline` captured or `visual_compare` found: a tab per screen, the change
 * as before and after with a slider or as the diff image, the changed areas with the
 * elements under them, and the button that makes the new shot the baseline.
 */
export function VisualCard({ r }: { r: Visual }) {
  const first = Math.max(0, r.screens.findIndex((s) => s.state === 'changed'));
  const [at, setAt] = useState(first);
  const [mode, setMode] = useState<'slider' | 'diff'>('slider');
  const [on, setOn] = useState<number | null>(null);
  const [accepted, setAccepted] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const fail = useApp((s) => s.fail);
  const s = r.screens[at];
  if (!s) return null;
  const compare = r.mode === 'compare';
  const changed = r.screens.filter((x) => x.state === 'changed');
  const open = r.screens.filter((x) => (x.state === 'changed' || x.state === 'new') && !accepted.includes(x.key));
  const accept = (keys: string[]) => {
    setBusy(true);
    transport
      .request({ type: 'AcceptVisual', project_path: r.project, run_id: r.run_id, keys })
      .then((a) => setAccepted((list) => [...list, ...a.keys]), fail)
      .finally(() => setBusy(false));
  };
  const showDiff = compare && s.state === 'changed' && mode === 'diff' && !!s.diff_path;
  const canAccept = compare && (s.state === 'changed' || s.state === 'new') && !remoteClient;
  return (
    <div className={cx('widget nest vis', compare ? 'vis-cmp' : 'vis-base')}>
      {r.screens.length > 1 && (
        <div className="uic-tabs" role="tablist" aria-label={t('visual.screens')}>
          {r.screens.map((x, j) => (
            <button key={x.key} type="button" role="tab" aria-selected={j === at} className={cx('uic-tab', j === at && 'on')} onClick={() => { setAt(j); setOn(null); }}>
              <i className={cx('vis-dot', STATE[x.state].cls)} data-tip={t(STATE[x.state].key)} />
              <span className="trunc vis-tab-name">{x.target.name}</span>
              <span className="num">{t('tool.imageSize', { width: x.target.width, height: x.target.height })}</span>
              <Icon name={x.target.theme === 'dark' ? 'moon' : 'sun'} size="sm" />
            </button>
          ))}
        </div>
      )}
      <div className="uic-b">
        <div className="vis-pic">
          {s.state === 'failed' ? (
            <p className="vis-fail"><Icon name="alert" size="sm" /><span>{s.error ?? t('visual.state.failed')}</span></p>
          ) : showDiff ? (
            <span className="vis-one" style={{ aspectRatio: `${s.target.width} / ${s.target.height}` }}><Pic path={s.diff_path!} alt={t('visual.diff')} /></span>
          ) : compare && s.state === 'changed' ? (
            <Slider screen={s} on={on} />
          ) : (
            s.current_path && <span className="vis-one" style={{ aspectRatio: `${s.target.width} / ${s.target.height}` }}><Pic path={s.current_path} alt={s.target.name} /></span>
          )}
        </div>
        <div className="vis-side">
          {compare && s.state === 'changed' && (
            <div className="seg" role="group" aria-label={t('visual.view')}>
              <button type="button" className={cx(mode === 'slider' && 'on')} aria-pressed={mode === 'slider'} onClick={() => setMode('slider')}>{t('visual.slider')}</button>
              <button type="button" className={cx(mode === 'diff' && 'on')} aria-pressed={mode === 'diff'} disabled={!s.diff_path} onClick={() => setMode('diff')}>{t('visual.diff')}</button>
            </div>
          )}
          {s.state === 'changed' ? (
            <ul className="uic-list">
              {s.regions.map((g, i) => (
                <li key={i}>
                  <button type="button" className={cx('uic-row', on === i && 'on')} aria-pressed={on === i} onClick={() => { setOn(on === i ? null : i); setMode('slider'); }}>
                    <i className="uic-sev bad" />
                    <span className="uic-rule trunc">{t('visual.region', { at: i + 1 })}</span>
                    <span className="uic-m num">{t('tool.imageSize', { width: Math.round(g.rect.width), height: Math.round(g.rect.height) })}</span>
                    <span className="uic-sel trunc" data-tip={g.elements.join('\n') || undefined}>{g.elements[0] ?? t('visual.noElements')}</span>
                  </button>
                </li>
              ))}
            </ul>
          ) : (
            <p className={cx('uic-none', s.state !== 'same' && 'quiet')}>
              <Icon name={s.state === 'same' ? 'check' : s.state === 'failed' ? 'alert' : 'image'} size="sm" />
              {t(s.state === 'same' ? 'visual.sameNote' : s.state === 'new' ? (compare ? 'visual.noBaseline' : 'visual.captured') : 'visual.state.failed')}
            </p>
          )}
        </div>
      </div>
      <div className="widget-f">
        <Icon name="compare" size="sm" />
        <span className="xs t2 trunc">{s.target.url}</span>
        <span className="grow" />
        {compare ? (
          <span className={cx('xs num', changed.length ? 'warnc' : 't3')}>{changed.length ? t('visual.summary', { changed: changed.length, total: r.screens.length }) : t('visual.allSame')}</span>
        ) : (
          <span className="xs t3 num">{t('visual.baselineOf', { total: r.screens.length })}</span>
        )}
        {canAccept && (accepted.includes(s.key) ? (
          <span className="xs add row gap-1"><Icon name="check" size="sm" />{t('visual.accepted')}</span>
        ) : (
          <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => accept([s.key])}>{t('visual.accept')}</button>
        ))}
        {compare && open.length > 1 && !remoteClient && (
          <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => accept(open.map((x) => x.key))}>{t('visual.acceptAll')}</button>
        )}
      </div>
    </div>
  );
}

// ---------- The app's log ----------

const KIND: Record<AppLogEntry['kind'], Key> = { console: 'logs.kind.console', exception: 'logs.kind.exception', network: 'logs.kind.network' };

const shortSource = (source: string) => source.replace(/^[a-z]+:\/\/[^/]+\//, '');

/** A request's address as short as it stays clear: the path on the app's own origin. */
function shortUrl(url: string, base: string | null): string {
  const origin = /^[a-z]+:\/\/[^/]+/i.exec(url)?.[0];
  if (!origin) return url;
  if (base && base.startsWith(origin)) return url.slice(origin.length) || '/';
  return url.replace(/^[a-z]+:\/\//i, '');
}

/** What went wrong with a request, in a word or a number: 404, CORS, slow and how long. */
function requestMeta(e: AppLogEntry): string {
  if (e.slow) return `${t('logs.slow')} · ${fmtDuration(e.duration_ms ?? 0)}`;
  if (e.status) return String(e.status);
  return e.text.split(/[:(]/)[0].trim();
}

/** One entry: a row that opens its stack, address and headers. */
function LogRow({ e, base }: { e: AppLogEntry; base: string | null }) {
  const [open, setOpen] = useState(false);
  const network = e.kind === 'network';
  const title = network && e.url ? `${e.method ?? 'GET'} ${shortUrl(e.url, base)}` : e.text;
  const meta = network ? requestMeta(e) : e.source ? shortSource(e.source) : '';
  const detail = Boolean(e.stack || e.headers.length || e.url || e.source);
  return (
    <li>
      <button type="button" className={cx('alog-row', open && 'on')} aria-expanded={detail ? open : undefined} disabled={!detail} onClick={() => setOpen(!open)}>
        <i className={cx('uic-sev', e.level === 'error' ? 'bad' : 'warn')} />
        <span className="alog-k">{t(KIND[e.kind])}</span>
        <span className={cx('alog-t trunc', network && 'mono')}>{title}</span>
        {e.count > 1 && <span className="alog-n num">{t('logs.times', { count: e.count })}</span>}
        <span className="alog-m num trunc">{meta}</span>
      </button>
      {open && (
        <div className="alog-b">
          {network && <div className="xs t2">{e.text}{e.duration_ms != null && !e.slow ? ` · ${fmtDuration(e.duration_ms)}` : ''}</div>}
          {e.url && <div className="mono xs trunc" data-tip={e.url}>{e.url}</div>}
          {e.kind !== 'network' && e.source && <div className="mono xs t3 trunc">{e.source}</div>}
          {e.stack && <pre className="mono">{e.stack}</pre>}
          {e.headers.length > 0 && (
            <pre className="mono">{e.headers.map((h) => `${h.name}: ${h.value}`).join('\n')}</pre>
          )}
        </div>
      )}
    </li>
  );
}

function LogList({ entries, base }: { entries: AppLogEntry[]; base: string | null }) {
  if (!entries.length) return <p className="uic-none"><Icon name="check" size="sm" />{t('logs.none')}</p>;
  return (
    <ul className="alog-list">
      {entries.map((e) => <LogRow key={e.id} e={e} base={base} />)}
    </ul>
  );
}

const counts = (entries: AppLogEntry[]) => ({
  errors: entries.filter((e) => e.level === 'error').length,
  warnings: entries.filter((e) => e.level === 'warning').length,
});

/** What `app_logs` read: errors and warnings, newest last, each with its details. */
export function AppLogsCard({ r }: { r: Logs }) {
  const { errors, warnings } = counts(r.entries);
  return (
    <div className="widget nest alog">
      <LogList entries={r.entries} base={r.url} />
      <div className="widget-f">
        <Icon name="term" size="sm" />
        <span className="xs t2 trunc">{r.url ?? ''}</span>
        <span className="grow" />
        {r.total > r.entries.length && <span className="xs t3 num">{t('logs.shownOf', { shown: r.entries.length, total: r.total })}</span>}
        <span className={cx('xs num', errors ? 'del' : 't3')}>{t('logs.counts', { errors, warnings })}</span>
      </div>
    </div>
  );
}

/** Found once per list of items: every tool row asks. */
const lastViews = new WeakMap<FeedItem[], string | null>();

function lastAppView(items: FeedItem[]): string | null {
  const known = lastViews.get(items);
  if (known !== undefined) return known;
  let found: string | null = null;
  for (let i = items.length - 1; i >= 0 && !found; i--) {
    const it = items[i];
    if (it.type !== 'tools') continue;
    for (let j = it.calls.length - 1; j >= 0; j--) {
      if (it.calls[j].result?.kind === 'app_view') {
        found = it.calls[j].id;
        break;
      }
    }
  }
  lastViews.set(items, found);
  return found;
}

/** The last look at the app in the feed: the card that carries the badge. */
export function useLastAppView(): string | null {
  return useActive((s) => lastAppView(s.items)) ?? null;
}

/** A quiet count of new errors in the app the session has open; it opens the log. */
export function LogsBadge({ url }: { url: string | null }) {
  const logs = useActive((s) => s.appLogs);
  const session = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const [entries, setEntries] = useState<AppLogEntry[] | null>(null);
  const [base, setBase] = useState<string | null>(null);
  // The app the log belongs to: the card of another address keeps quiet.
  const mine = !!logs && !!session && (logs.errors > 0 || logs.warnings > 0) && !(url && logs.url && !url.startsWith(logs.url));
  // Looking clears the badge; the log that was opened stays until it is closed.
  if (!mine && !entries) return null;
  const look = () => session && transport.request({ type: 'GetAppLogs', session_id: session, mark_seen: true }).then((r) => { setBase(r.url); setEntries(r.entries); }, fail);
  const label = logs ? t('logs.badge', { errors: logs.errors, warnings: logs.warnings }) : '';
  return (
    <>
      {mine && logs && (
        <button type="button" className={cx('logs-badge', logs.errors ? 'bad' : 'warn')} aria-label={label} data-tip={label} onClick={(e) => { e.stopPropagation(); void look(); }}>
          <Icon name="alert" size="xs" />
          <span className="num">{logs.errors || logs.warnings}</span>
        </button>
      )}
      {entries && (
        <Modal title={t('logs.title')} onClose={() => setEntries(null)}>
          <div className="alog-modal"><LogList entries={entries} base={base} /></div>
        </Modal>
      )}
    </>
  );
}

// ---------- Checks before the turn ends ----------

const GATE_KIND: Record<GateCheck['kind'], Key> = { command: 'gate.kind.command', ui_check: 'gate.kind.ui_check', visual: 'gate.kind.visual', board: 'gate.kind.board' };

/** A check's outcome in words: green, or what the core's code says. */
function checkStatus(c: GateCheck): string {
  const [code, n] = c.summary.split(':');
  if (c.kind === 'board') return t('gate.claimed');
  if (code === 'not_allowed') return t('gate.notAllowed');
  if (code === 'changed') return t('gate.screensChanged', { count: Number(n) });
  if (c.ok) return t('gate.ok');
  if (code === 'exit') return t('gate.exit', { code: n });
  if (code === 'timeout') return t('gate.timeout', { seconds: n });
  if (code === 'errors') return t('gate.errors', { count: Number(n) });
  return t('gate.red');
}

function CheckRow({ c }: { c: GateCheck }) {
  const [open, setOpen] = useState(!c.ok);
  const body = c.output || c.result || (c.kind === 'board' && c.summary);
  const warn = c.kind === 'visual' && c.summary.startsWith('changed');
  return (
    <li className="gate-check">
      <button type="button" className="gate-row" aria-expanded={body ? open : undefined} disabled={!body} onClick={() => setOpen(!open)}>
        <Icon name={!c.ok ? 'x' : warn ? 'image' : c.summary === 'not_allowed' ? 'minus' : 'check'} size="sm" className={!c.ok ? 'del' : warn ? 'warnc' : c.summary === 'not_allowed' ? 't3' : 'add'} />
        <span className="gate-k">{t(GATE_KIND[c.kind])}</span>
        <span className="gate-n trunc mono">{c.kind === 'command' ? c.name : c.kind === 'board' ? c.summary : ''}</span>
        <span className={cx('gate-s xs', !c.ok ? 'del' : 't3')}>{checkStatus(c)}</span>
        {c.duration_ms > 0 && <span className="xs t3 num">{fmtDuration(c.duration_ms)}</span>}
        {body ? <Icon name={open ? 'down' : 'right'} size="xs" /> : <span className="i i-xs" aria-hidden="true" />}
      </button>
      {open && c.output && <pre className="hookline-b mono">{c.output}</pre>}
      {open && c.result?.kind === 'ui_check' && <UiCheckCard r={c.result} />}
      {open && c.result?.kind === 'visual' && <VisualCard r={c.result} />}
    </li>
  );
}

/** "Checks before finishing: 3 of 3 green", or what failed; it opens to the checks. */
export function GateLine({ item }: { item: Extract<FeedItem, { type: 'gate' }> }) {
  const g = item.gate;
  const [open, setOpen] = useState(false);
  const total = g.checks.length;
  const red = g.checks.filter((c) => !c.ok).length;
  const text = g.passed
    ? t('gate.passed', { passed: total, total })
    : g.gave_up
      ? t('gate.gaveUp', { failed: red, total, max: g.max_attempts })
      : t('gate.failed', { failed: red, total, attempt: g.attempt, max: g.max_attempts });
  return (
    <div className="hookline gateline" role="note">
      <button type="button" className={cx('live', !g.passed && 'cut')} aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name={g.passed ? 'check' : g.gave_up ? 'alert' : 'repeat'} size="sm" className={g.passed ? 'add' : 'del'} />
        <span className="trunc">{text}</span>
        <Icon name={open ? 'down' : 'right'} size="xs" />
      </button>
      {!g.passed && (
        <p className="xs t3 gate-cost">
          <span>{t('gate.retryCost')}</span>{' '}
          {!remoteClient && <button type="button" className="btn btn-ghost btn-sm" onClick={() => useApp.getState().setView('quality')}>{t('gate.settings')}</button>}
        </p>
      )}
      {open && (
        <div className="gate-b">
          <ul className="gate-list">
            {g.checks.map((c, i) => <CheckRow key={i} c={c} />)}
          </ul>
          {g.changed.length > 0 && <p className="xs t3 gate-files"><span>{t('gate.changed')}</span> <span className="mono">{g.changed.join(', ')}</span></p>}
        </div>
      )}
    </div>
  );
}

// ---------- The board ----------

const POST_KIND: Record<BoardView['posts'][number]['kind'], { key: Key; cls: string }> = {
  done: { key: 'board.kind.done', cls: 'ok' },
  note: { key: 'board.kind.note', cls: '' },
  handover: { key: 'board.kind.handover', cls: 'wait' },
  system: { key: 'board.kind.system', cls: '' },
};

/** The board of the open project, kept current by the core's updates. */
export function useBoard(project: string | null | undefined): [BoardView | null, (b: BoardView) => void] {
  const [board, setBoard] = useState<BoardView | null>(null);
  const fail = useApp((s) => s.fail);
  useEffect(() => {
    if (!project) return;
    let live = true;
    let mine: string | null = null;
    const load = () => transport.request({ type: 'GetBoard', project_path: project }).then((r) => { if (live) { mine = r.board.project; setBoard(r.board); } }, fail);
    void load();
    const off = transport.subscribe((_, e) => {
      if (e.type === 'BoardUpdated' && (e.board.project === mine || e.board.project === project)) setBoard(e.board);
    });
    return () => {
      live = false;
      off();
    };
  }, [project, fail]);
  return [board, setBoard];
}

export function BoardPane() {
  const project = useActive((s) => s.summary.project_path);
  const me = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const [board, setBoard] = useBoard(project);
  const posts = useMemo(() => (board ? [...board.posts].reverse() : []), [board]);
  if (!board) return <div className="rp-board"><div className="skel w55" /></div>;
  if (!board.claims.length && !board.posts.length) {
    return (
      <div className="rp-empty">
        <div className="empty nest">
          <span className="ic"><Icon name="board" /></span>
          <b>{t('board.empty')}</b>
          <p>{t('board.emptyText')}</p>
        </div>
      </div>
    );
  }
  const release = (id: string) => project && transport.request({ type: 'ReleaseBoardClaim', project_path: project, claim_id: id }).then((r) => setBoard(r.board), fail);
  const who = (session: string, title: string) => (session === me ? t('board.you') : title || t('board.henia'));
  return (
    <div className="rp-board">
      <div className="caps rp-h">{t('board.claims')}</div>
      {board.claims.length === 0 ? (
        <p className="xs t3 board-none">{t('board.noClaims')}</p>
      ) : (
        <ul className="board-list">
          {board.claims.map((c) => (
            <li key={c.id} className="board-claim">
              <div className="board-top">
                <span className={cx('board-dot', c.session_id === me && 'me')} />
                <b className="trunc">{who(c.session_id, c.session_title)}</b>
                <span className="xs t3 num">{fmtAgo(c.at)}</span>
                <span className="grow" />
                {!remoteClient && <IconButton small label={t('board.releaseLabel', { session: c.session_title })} icon="x" onClick={() => void release(c.id)} />}
              </div>
              <div className="board-paths">
                {c.paths.map((p) => <span key={p} className="board-path mono trunc" data-tip={p}>{p}</span>)}
              </div>
              {c.note && <p className="xs t2 board-note">{c.note}</p>}
            </li>
          ))}
        </ul>
      )}
      <div className="caps rp-h">{t('board.posts')}</div>
      {posts.length === 0 ? (
        <p className="xs t3 board-none">{t('board.noPosts')}</p>
      ) : (
        <ul className="board-list">
          {posts.map((p) => (
            <li key={p.id} className="board-post">
              <div className="board-top">
                <span className={cx('badge', POST_KIND[p.kind].cls)}>{t(POST_KIND[p.kind].key)}</span>
                {p.kind !== 'system' && <b className="trunc">{who(p.session_id, p.session_title)}</b>}
                <span className="grow" />
                <span className="xs t3 num">{fmtAgo(p.at)}</span>
              </div>
              <p className="board-text">{p.text}</p>
              {p.paths.length > 0 && (
                <div className="board-paths">
                  {p.paths.map((x) => <span key={x} className="board-path mono trunc" data-tip={x}>{x}</span>)}
                </div>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
