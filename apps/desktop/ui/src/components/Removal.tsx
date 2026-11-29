// Archiving and deleting sessions: the menu items, the confirm dialog, the toast that
// offers a session back, the archive and the palette commands.
import { useMemo, useState } from 'react';
import { remoteClient } from '../transport';
import { listed, useApp } from '../state/store';
import { t } from '../i18n';
import { cx, fmtWhen } from '../lib/format';
import { projectName } from '../lib/folder';
import { register } from '../lib/commands';
import { Icon, IconButton, Modal } from './ui';

/** "Archive" and "Delete…" for a session menu. A phone may archive but not delete. */
export function RemovalItems({ id, close }: { id: string; close: () => void }) {
  return (
    <>
      <button type="button" role="menuitem" className="mi" data-act="archive" onClick={() => { close(); void useApp.getState().archiveSession(id); }}>
        <Icon name="archive" size="sm" /><span className="trunc">{t('session.archive')}</span>
      </button>
      {!remoteClient && (
        <button type="button" role="menuitem" className="mi is-danger" data-act="delete" onClick={() => { close(); useApp.getState().askDelete(id); }}>
          <Icon name="trash" size="sm" /><span className="trunc">{t('session.delete')}</span>
          <span className="end"><kbd>{t('key.delete')}</kbd></span>
        </button>
      )}
    </>
  );
}

/** Asks before deleting, naming what goes with the session. */
export function DeleteSessionDialog() {
  const deleting = useApp((s) => s.deleting);
  const title = useApp((s) => s.summaries.find((x) => x.id === s.deleting?.id)?.title ?? '');
  const [busy, setBusy] = useState(false);
  if (!deleting) return null;
  const { askDelete, deleteSession } = useApp.getState();
  const p = deleting.preview;
  const unmerged = p?.unmerged ?? [];
  const facts = p
    ? [
        p.running && t('delete.running'),
        p.subsessions > 0 && t('delete.subsessions', { count: p.subsessions }),
        p.subagents > 0 && t('delete.subagents', { count: p.subagents }),
        p.tasks > 0 && t('delete.tasks', { count: p.tasks }),
      ].filter((f): f is string => !!f)
    : [];
  const confirm = async () => {
    setBusy(true);
    await deleteSession(deleting.id, unmerged.length > 0);
    setBusy(false);
  };
  return (
    <Modal
      title={t('delete.title', { name: p?.title ?? title })}
      onClose={() => askDelete(null)}
      footer={
        <>
          <button type="button" className="btn btn-secondary" data-autofocus onClick={() => askDelete(null)}>{t('common.cancel')}</button>
          <button type="button" className="btn btn-danger" disabled={!p || !!p.blocked || busy} onClick={() => void confirm()}>
            {busy && <span className="spin" />}{unmerged.length ? t('delete.confirmWithWork') : t('delete.confirm')}
          </button>
        </>
      }
    >
      <div className="stack del-dlg">
        <p>{t('delete.text')}</p>
        {!p && <p className="del-wait"><span className="spin" />{t('delete.checking')}</p>}
        {facts.length > 0 && (
          <ul className="del-facts">
            {facts.map((f) => <li key={f}>{f}</li>)}
          </ul>
        )}
        {p?.blocked && (
          <div className="alert nest warn" role="alert"><Icon name="alert" /><div className="grow"><b>{t('delete.blocked')}</b></div></div>
        )}
        {unmerged.length > 0 && (
          <div className="alert nest bad" role="alert">
            <Icon name="alert" />
            <div className="grow">
              <b>{t('delete.unmerged', { count: unmerged.length })}</b>
              <ul className="del-copies">
                {unmerged.map((c) => (
                  <li key={c.workspace_id}><Icon name="branch" size="xs" /><span className="trunc">{c.label}</span>{c.changed_files > 0 && <span className="t3 num">{t('delete.files', { count: c.changed_files })}</span>}</li>
                ))}
              </ul>
            </div>
          </div>
        )}
      </div>
    </Modal>
  );
}

/** The quiet toast after a delete or an archive, with the way back. */
export function UndoToast() {
  const undo = useApp((s) => s.undo);
  if (!undo) return null;
  return (
    <div className="toast nest undo-toast" key={`${undo.kind}:${undo.id}:${undo.ms}`}>
      <Icon name={undo.kind === 'deleted' ? 'trash' : 'archive'} />
      <div className="grow"><b className="trunc">{t(undo.kind === 'deleted' ? 'undo.deleted' : 'undo.archived')}</b><p className="trunc">{undo.title}</p></div>
      <button type="button" className="btn btn-secondary btn-sm" onClick={() => void useApp.getState().undoLast()}>
        <Icon name="undo" size="sm" />{t('undo.action')}
      </button>
      <IconButton small label={t('toast.dismiss')} icon="x" onClick={() => useApp.setState({ undo: null })} />
      <span className="bar undo-bar" style={{ animationDuration: `${undo.ms}ms` }} />
    </div>
  );
}

/** Archived sessions: those whose parent is not archived too, newest first. */
function useArchived() {
  const summaries = useApp((s) => s.summaries);
  return useMemo(() => {
    const archived = summaries.filter((s) => s.archived_at && !s.deleted_at && s.kind !== 'subagent');
    const ids = new Set(archived.map((s) => s.id));
    return archived.filter((s) => !s.parent_id || !ids.has(s.parent_id)).sort((a, b) => (b.archived_at ?? 0) - (a.archived_at ?? 0));
  }, [summaries]);
}

/** The entry to the archive at the foot of the sidebar, there only when it holds something. */
export function ArchiveEntry() {
  const count = useArchived().length;
  if (!count) return null;
  return (
    <button type="button" className="nav" data-act="archive-open" onClick={() => useApp.getState().showArchive(true)}>
      <Icon name="archive" /><span className="trunc">{t('archive.nav')}</span>
      <span className="end"><span className="n num">{count}</span></span>
    </button>
  );
}

/** The archive: a searchable list with restore and delete. */
export function ArchiveDialog() {
  const open = useApp((s) => s.archiveOpen);
  const archived = useArchived();
  const [query, setQuery] = useState('');
  if (!open) return null;
  const { showArchive, unarchiveSession, askDelete } = useApp.getState();
  const q = query.trim().toLowerCase();
  const found = archived.filter((s) => !q || s.title.toLowerCase().includes(q) || projectName(s.project_path).toLowerCase().includes(q));
  const close = () => {
    showArchive(false);
    setQuery('');
  };
  return (
    <Modal title={t('archive.title')} onClose={close}>
      <div className="stack arch">
        {archived.length > 0 && (
          <span className="in-wrap">
            <Icon name="search" size="sm" />
            <input className="input" data-autofocus placeholder={t('archive.search')} aria-label={t('archive.search')} value={query} onChange={(e) => setQuery(e.target.value)} />
          </span>
        )}
        {found.length > 0 ? (
          <ul className="arch-list scroll" aria-label={t('archive.title')}>
            {found.map((s) => (
              <li key={s.id} className="arch-row">
                <span className="grow">
                  <span className="trunc arch-t">{s.title}</span>
                  <small className="trunc t3">{projectName(s.project_path)}<span aria-hidden="true"> · </span>{t('archive.when', { when: fmtWhen(s.archived_at ?? s.updated_at) })}</small>
                </span>
                <IconButton small label={t('archive.restore')} icon="undo"onClick={() => void unarchiveSession(s.id)} />
                {!remoteClient && <IconButton small label={t('archive.delete')} icon="trash" onClick={() => askDelete(s.id)} />}
              </li>
            ))}
          </ul>
        ) : (
          <div className={cx('empty nest arch-empty')}>
            <span className="ic"><Icon name="archive" /></span>
            <b>{archived.length ? t('archive.nothingFound') : t('archive.empty')}</b>
            <p>{archived.length ? t('archive.nothingFoundText') : t('archive.emptyText')}</p>
          </div>
        )}
      </div>
    </Modal>
  );
}

/** Palette commands: archive or delete the open session, open the archive. */
export function installRemovalCommands() {
  const open = () => {
    const { view, activeId, summaries } = useApp.getState();
    const s = view === 'session' && activeId ? summaries.find((x) => x.id === activeId) : undefined;
    return s && listed(s) ? s : undefined;
  };
  const keywords = () => t('archive.keywords');
  register({ id: 'session.archive', title: () => t('archive.cmd'), group: 'actions', icon: 'archive', keywords, when: () => !!open(), run: () => void useApp.getState().archiveSession(open()!.id) });
  register({ id: 'session.delete', title: () => t('delete.cmd'), group: 'actions', icon: 'trash', keywords, when: () => !remoteClient && !!open(), run: () => useApp.getState().askDelete(open()!.id) });
  register({
    id: 'session.archiveOpen',
    title: () => t('archive.openCmd'),
    group: 'actions',
    icon: 'archive',
    keywords,
    when: () => useApp.getState().summaries.some((s) => s.archived_at && !s.deleted_at),
    run: () => useApp.getState().showArchive(true),
  });
}
