// The Files tab: the project tree, folders read when opened, Git's marks, a viewer with
// highlighting (read only: the agent edits files too, and two writers would overwrite each
// other), and the actions on a file: insert as @file, show in the file manager, open a
// terminal there. It follows the agent: a finished tool call refreshes it.
import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent } from 'react';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { documentKind, openDocument } from '../lib/documents';
import { insertIntoComposer } from '../lib/composerBus';
import { editCreate, editMkdir, gitStatus, langOf, listDir, markOf, readFile, reveal, visible, type FsEntry, type FsText, canEditFiles } from '../lib/explorer';
import { useTerminals } from '../lib/terminals';
import { useConflicts, type ConflictFolder } from '../lib/conflicts';
import { Icon, IconButton } from './ui';
import { spaceClient } from '../lib/spaceClient';
import { FileEditor } from './FileEditor';
import { isEnvFile } from '../lib/envFile';

const MARK: Record<string, { key: Key; cls: string; short: string }> = {
  M: { key: 'files.mark.modified', cls: 'm-mod', short: 'M' },
  A: { key: 'files.mark.added', cls: 'm-new', short: 'A' },
  '?': { key: 'files.mark.new', cls: 'm-new', short: 'U' },
  D: { key: 'files.mark.deleted', cls: 'm-del', short: 'D' },
  R: { key: 'files.mark.renamed', cls: 'm-mod', short: 'R' },
  '!': { key: 'files.mark.ignored', cls: 'm-ign', short: '' },
};

type Row = { entry: FsEntry; depth: number };

function Viewer({ root, path, onClose, onEdit }: { root: string; path: string; onClose: () => void; onEdit?: () => void }) {
  const [file, setFile] = useState<{ path: string; data: FsText | null; html: string | null; error: string | null } | null>(null);
  useEffect(() => {
    let live = true;
    readFile(root, path).then(
      async (data) => {
        const lang = langOf(path);
        const html = data.text && lang && data.text.length < 200_000 ? (await import('../lib/highlight')).highlight(data.text, lang) : null;
        if (live) setFile({ path, data, html, error: null });
      },
      (e) => live && setFile({ path, data: null, html: null, error: String(e) }),
    );
    return () => {
      live = false;
    };
  }, [root, path]);
  const current = file?.path === path ? file : null;
  return (
    <div className="fx-view">
      <div className="fx-view-h">
        <Icon name="file" size="sm" />
        <span className="mono trunc grow">{path}</span>
        {onEdit && current?.data?.text != null && <IconButton small label={t('files.edit')} icon="pencil" onClick={onEdit} />}
        <IconButton small label={t('common.close')} icon="x" onClick={onClose} />
      </div>
      {!current ? (
        <div className="skel w55" />
      ) : current.error ? (
        <p className="xs del fx-note">{current.error}</p>
      ) : current.data?.text == null ? (
        <p className="xs t3 fx-note">{t('files.cannotShow')}</p>
      ) : current.html ? (
        // highlight.js escapes the file, its output holds only its own span tags.
        <pre className="fx-code scroll" dangerouslySetInnerHTML={{ __html: current.html }} />
      ) : (
        <pre className="fx-code scroll">{current.data.text}</pre>
      )}
    </div>
  );
}

/** The copy whose conflict markers the user resolves: its files, retry and back. */
function ConflictBar({ folder, onOpen }: { folder: ConflictFolder; onOpen: (path: string) => void }) {
  const close = useConflicts((s) => s.close);
  const [busy, setBusy] = useState(false);
  const retry = async () => {
    setBusy(true);
    try {
      await transport.request({ type: 'RetryMerge', item_id: folder.itemId });
      close();
    } catch (e) {
      useApp.getState().fail(e);
    }
    setBusy(false);
  };
  return (
    <div className="fx-conf">
      <div className="row gap-1">
        <Icon name="alert" size="sm" className="warn-c" />
        <b className="trunc grow">{t('files.resolving', { label: folder.label })}</b>
      </div>
      <p className="xs t3">{t('files.resolvingNote')}</p>
      <div className="fx-conf-files">
        {folder.files.map((f) => (
          <button key={f} type="button" className="chip mono" onClick={() => onOpen(f)}>
            <Icon name="file" size="xs" /><span className="trunc">{f}</span>
          </button>
        ))}
      </div>
      <div className="row gap-1">
        <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void retry()}>{busy && <span className="spin" />}{t('files.mergeAgain')}</button>
        <button type="button" className="btn btn-ghost btn-sm" onClick={close}>{t('files.backToProject')}</button>
      </div>
    </div>
  );
}

export function FilesPane() {
  const project = useApp((s) => s.projectPath);
  const conflict = useConflicts((s) => s.folder);
  return <FilesTree key={conflict?.root ?? project} />;
}

/** What the explorer of a folder showed when the panel was closed, so it opens on the same. */
interface Shown { open: Set<string>; showHidden: boolean; selected: string | null; viewing: string | null; editing: { path: string; isNew: boolean } | null }
const shown = new Map<string, Shown>();

const TREE_KEY = 'henia.filesTree';
const MIN_TREE = 64, MIN_VIEW = 160;

/** The edge between the tree and the open file: drag it, or use the arrow keys; a double click resets it. */
function SplitGrip({ height, onHeight }: { height: number | null; onHeight: (h: number | null) => void }) {
  const tree = (grip: HTMLElement) => grip.previousElementSibling as HTMLElement;
  const clamp = (grip: HTMLElement, h: number) => {
    const bottom = grip.parentElement!.getBoundingClientRect().bottom;
    const max = bottom - tree(grip).getBoundingClientRect().top - MIN_VIEW;
    return Math.round(Math.max(MIN_TREE, Math.min(h, max)));
  };
  return (
    <div
      className="fx-split"
      role="separator"
      aria-orientation="horizontal"
      aria-label={t('files.resize')}
      aria-valuenow={height ?? undefined}
      aria-valuemin={MIN_TREE}
      tabIndex={0}
      onDoubleClick={() => onHeight(null)}
      onKeyDown={(e) => {
        if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
          e.preventDefault();
          const now = tree(e.currentTarget).getBoundingClientRect().height;
          onHeight(clamp(e.currentTarget, now + (e.key === 'ArrowDown' ? 24 : -24)));
        }
        if (e.key === 'Home') onHeight(null);
      }}
      onPointerDown={(e) => {
        e.preventDefault();
        const grip = e.currentTarget;
        grip.setPointerCapture(e.pointerId);
        const top = tree(grip).getBoundingClientRect().top;
        const move = (m: PointerEvent) => onHeight(clamp(grip, m.clientY - top));
        const up = () => {
          grip.removeEventListener('pointermove', move);
          grip.removeEventListener('pointerup', up);
          grip.removeEventListener('pointercancel', up);
        };
        grip.addEventListener('pointermove', move);
        grip.addEventListener('pointerup', up);
        grip.addEventListener('pointercancel', up);
      }}
    />
  );
}

function FilesTree() {
  const project = useApp((s) => s.projectPath);
  const conflict = useConflicts((s) => s.folder);
  const root = conflict?.root ?? project;
  const before = root ? shown.get(root) : undefined;
  const setPanel = useApp((s) => s.setPanel);
  const fail = useApp((s) => s.fail);
  const [children, setChildren] = useState<Record<string, FsEntry[]>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [open, setOpen] = useState<Set<string>>(() => new Set(before?.open ?? ['']));
  const [git, setGit] = useState<Record<string, string>>({});
  const [showHidden, setShowHidden] = useState(before?.showHidden ?? false);
  const [selected, setSelected] = useState<string | null>(before?.selected ?? null);
  const [viewing, setViewing] = useState<string | null>(before?.viewing ?? null);
  // Office only: the manual editor of a file, and the name being typed for a new file or folder.
  const [editing, setEditing] = useState<{ path: string; isNew: boolean } | null>(before?.editing && !before.editing.isNew ? before.editing : null);
  useEffect(() => {
    if (root) shown.set(root, { open, showHidden, selected, viewing, editing });
  }, [root, open, showHidden, selected, viewing, editing]);
  const [creating, setCreating] = useState<{ kind: 'file' | 'dir'; name: string } | null>(null);
  const [treeHeight, setTreeHeight] = useState<number | null>(() => Number(localStorage.getItem(TREE_KEY)) || null);
  const resizeTree = (h: number | null) => {
    setTreeHeight(h);
    if (h === null) localStorage.removeItem(TREE_KEY);
    else localStorage.setItem(TREE_KEY, String(h));
  };
  const tree = useRef<HTMLDivElement>(null);
  const openRef = useRef(open);
  useEffect(() => {
    openRef.current = open;
  }, [open]);

  const load = useCallback(
    (dir: string) => listDir(root, dir, showHidden).then((list) => {
      setChildren((c) => ({ ...c, [dir]: list }));
      setErrors((e) => { const next = { ...e }; delete next[dir]; return next; });
    }, (error: unknown) => setErrors((e) => ({ ...e, [dir]: String(error) }))),
    [root, showHidden],
  );
  const refresh = useCallback(() => {
    if (!root) return;
    void gitStatus(root).then(setGit, () => setGit({}));
    for (const dir of openRef.current) void load(dir);
  }, [root, load]);

  useEffect(() => {
    if (!root) return;
    refresh();
  }, [root, refresh]);

  // The agent changed something: read the open folders and Git again, a moment later.
  useEffect(() => {
    let timer: ReturnType<typeof setTimeout> | undefined;
    const off = transport.subscribe((_, e) => {
      if (e.type !== 'ToolCallFinished' && e.type !== 'TurnFinished') return;
      clearTimeout(timer);
      timer = setTimeout(refresh, 700);
    });
    const onFocus = () => refresh();
    addEventListener('focus', onFocus);
    return () => {
      off();
      clearTimeout(timer);
      removeEventListener('focus', onFocus);
    };
  }, [refresh]);

  const rows = useMemo(() => {
    const out: Row[] = [];
    const walk = (dir: string, depth: number) => {
      for (const entry of children[dir] ?? []) {
        if (!visible(entry, git, showHidden)) continue;
        out.push({ entry, depth });
        if (entry.dir && open.has(entry.path)) walk(entry.path, depth + 1);
      }
    };
    walk('', 0);
    return out;
  }, [children, open, git, showHidden]);

  const toggle = (e: FsEntry) => {
    const next = new Set(open);
    if (next.has(e.path)) next.delete(e.path);
    else {
      next.add(e.path);
      if (!children[e.path]) void load(e.path);
    }
    setOpen(next);
  };
  const activate = (e: FsEntry) => {
    setSelected(e.path);
    if (e.dir) toggle(e);
    // A dotfile such as .env, or a type the viewers do not know, is read only by the editor.
    else if (canEditFiles && (e.name.startsWith('.') || isEnvFile(e.path) || documentKind(e.path) === 'unsupported')) { setViewing(null); setEditing({ path: e.path, isNew: false }); }
    else if (documentKind(e.path) !== 'text') openDocument(e.path, undefined, root);
    else { setEditing(null); setViewing(e.path); }
  };
  const parentOf = (path: string) => path.split('/').slice(0, -1).join('/');
  const folderOf = (e: FsEntry) => (e.dir ? e.path : parentOf(e.path));
  const joinRoot = (rel: string) => (rel ? `${root.replace(/[\\/]+$/, '')}${root.includes('\\') ? '\\' : '/'}${rel.split('/').join(root.includes('\\') ? '\\' : '/')}` : root);

  const create = async () => {
    if (!creating) return;
    const name = creating.name.trim().replace(/^\/+|\/+$/g, '');
    if (!name) return;
    const base = sel ? folderOf(sel) : '';
    const path = base ? `${base}/${name}` : name;
    try {
      if (creating.kind === 'dir') {
        await editMkdir(root, path);
        setOpen((o) => new Set(o).add(base));
      } else {
        await editCreate(root, path);
        setViewing(null); setEditing({ path, isNew: true });
      }
      setCreating(null);
      refresh();
    } catch (e) {
      fail(e);
    }
  };

  const insertRef = (e: FsEntry) => insertIntoComposer(`@${e.path}${e.dir ? '/' : ''}`);
  const terminalHere = (e: FsEntry) => {
    useTerminals.getState().open(joinRoot(folderOf(e)));
    setPanel(true, 'terminal');
  };

  const onKey = (ev: KeyboardEvent) => {
    const i = rows.findIndex((r) => r.entry.path === selected);
    const at = (k: number) => rows[Math.max(0, Math.min(rows.length - 1, k))]?.entry;
    const go = (e?: FsEntry) => {
      if (!e) return;
      ev.preventDefault();
      setSelected(e.path);
      tree.current?.querySelector<HTMLElement>(`[data-path="${CSS.escape(e.path)}"]`)?.focus();
    };
    const cur = i >= 0 ? rows[i].entry : undefined;
    if (ev.key === 'ArrowDown') go(at(i + 1));
    else if (ev.key === 'ArrowUp') go(at(i - 1));
    else if (ev.key === 'ArrowRight' && cur?.dir && !open.has(cur.path)) {
      ev.preventDefault();
      toggle(cur);
    } else if (ev.key === 'ArrowLeft' && cur) {
      if (cur.dir && open.has(cur.path)) {
        ev.preventDefault();
        toggle(cur);
      } else go(rows.find((r) => r.entry.path === parentOf(cur.path))?.entry);
    } else if (ev.key === 'Enter' && cur) {
      ev.preventDefault();
      activate(cur);
    }
  };

  if (!root) return <div className="rp-empty"><div className="empty nest"><span className="ic"><Icon name="folder" /></span><b>{t('files.noProject')}</b></div></div>;
  const sel = rows.find((r) => r.entry.path === selected)?.entry;

  return (
    <div className={cx('fx', (viewing || editing) && 'with-view')}>
      <div className="rp-sum fx-bar">
        <span className="trunc med">{root.split(/[\\/]/).filter(Boolean).pop()}</span>
        <span className="grow" />
        {sel && (
          <>
            <IconButton small label={t('files.insert')} icon="arrow" onClick={() => insertRef(sel)} />
            {!spaceClient && <IconButton small label={t('files.reveal')} icon="ext" onClick={() => void reveal(root, sel.path).catch(fail)} />}
            {!spaceClient && <IconButton small label={t('files.terminalHere')} icon="term" onClick={() => terminalHere(sel)} />}
          </>
        )}
        {canEditFiles && <IconButton small label={t('files.newFile')} icon="plus" onClick={() => setCreating({ kind: 'file', name: '' })} />}
        {canEditFiles && <IconButton small label={t('files.newFolder')} icon="folder" onClick={() => setCreating({ kind: 'dir', name: '' })} />}
        <IconButton small label={showHidden ? t('files.hideHidden') : t('files.showHidden')} icon="eye" pressed={showHidden} onClick={() => setShowHidden(!showHidden)} />
        <IconButton small label={t('files.refresh')} icon="refresh" onClick={refresh} />
      </div>
      {creating && (
        <form className="fx-new" onSubmit={(ev) => { ev.preventDefault(); void create(); }}>
          <Icon name={creating.kind === 'dir' ? 'folder' : 'file'} size="sm" />
          <input className="fx-new-in mono" autoFocus value={creating.name} spellCheck={false} autoComplete="off" placeholder={t('files.newName')} aria-label={creating.kind === 'dir' ? t('files.newFolder') : t('files.newFile')} onChange={(ev) => setCreating({ ...creating, name: ev.target.value })} onKeyDown={(ev) => { if (ev.key === 'Escape') setCreating(null); }} />
          <button type="submit" className="btn btn-primary btn-sm" disabled={!creating.name.trim()}>{t('files.create')}</button>
          <IconButton small label={t('common.cancel')} icon="x" onClick={() => setCreating(null)} />
        </form>
      )}
      {conflict && <ConflictBar folder={conflict} onOpen={(path) => { setSelected(path); setViewing(path); }} />}
      <div className="fx-tree scroll" role="tree" aria-label={t('files.tree')} ref={tree} onKeyDown={onKey} style={(viewing || editing) && treeHeight ? { flexBasis: treeHeight } : undefined}>
        {Object.entries(errors).map(([dir, error]) => <p key={dir} className="xs del fx-note" role="alert">{dir ? `${dir}: ` : ''}{error}</p>)}
        {errors[''] ? null : !children[''] ? (
          <div className="skel w55" />
        ) : !rows.length ? (
          <p className="xs t3 fx-note">{t('files.empty')}</p>
        ) : (
          rows.map(({ entry: e, depth }) => {
            const mark = markOf(e, git);
            const m = mark ? MARK[mark] : null;
            return (
              <div
                key={e.path}
                data-path={e.path}
                role="treeitem"
                aria-level={depth + 1}
                aria-expanded={e.dir ? open.has(e.path) : undefined}
                aria-selected={selected === e.path}
                tabIndex={selected === e.path || (!selected && rows[0].entry === e) ? 0 : -1}
                className={cx('fx-row', selected === e.path && 'on', m?.cls)}
                style={{ paddingLeft: `calc(var(--space-2) + ${depth} * var(--space-4))` }}
                draggable
                onDragStart={(d) => d.dataTransfer.setData('text/plain', `@${e.path}`)}
                onClick={() => activate(e)}
                onDoubleClick={() => !e.dir && insertRef(e)}
              >
                <Icon name={e.dir ? (open.has(e.path) ? 'down' : 'right') : 'file'} size="xs" />
                <span className="trunc">{e.name}</span>
                {m && m.short && <span className="fx-mark" aria-label={t(m.key)} data-tip={t(m.key)}>{m.short}</span>}
                {m && !m.short && <span className="sr-only">{t(m.key)}</span>}
              </div>
            );
          })
        )}
      </div>
      {(viewing || editing) && <SplitGrip height={treeHeight} onHeight={resizeTree} />}
      {editing ? (
        <FileEditor key={editing.path} root={root} path={editing.path} isNew={editing.isNew} onClose={() => setEditing(null)} onSaved={refresh} />
      ) : viewing && <Viewer root={root} path={viewing} onClose={() => setViewing(null)} onEdit={canEditFiles ? () => setEditing({ path: viewing, isNew: false }) : undefined} />}
    </div>
  );
}

/** For the palette: the Files tab. */
export const openFiles = () => useApp.getState().setPanel(true, 'files');
