// Settings > Data: where Henia keeps its data, moving it or opening a folder moved by hand,
// and the room isolated copies take, with a safe way to clean them.
import { useEffect, useState } from 'react';
import type { WorkspaceStatus } from '@protocol/WorkspaceStatus';
import type { WorkspaceSize } from '@protocol/WorkspaceSize';
import { isDesktop, transport } from '../transport';
import { useApp } from '../state/store';
import { t, fmtNumber, type Key } from '../i18n';
import { cx } from '../lib/format';
import { pickFolder } from '../lib/folder';
import { dataFolder, problemText, type FolderCheck, type FolderInfo } from '../lib/dataFolder';
import { Icon, Modal } from '../components/ui';
import { fmtMemory } from './Processes';
import { Page } from './Settings';

const fail = (e: unknown) => useApp.getState().fail(e);
const SLOW = { timeoutMs: 600_000 };

export function DataPage() {
  const [info, setInfo] = useState<FolderInfo | null>(null);
  useEffect(() => {
    dataFolder.info().then(setInfo, fail);
  }, []);
  return (
    <Page title="data.title" note="data.note">
      {info && <FolderSection info={info} />}
      <CopiesSection />
    </Page>
  );
}

type Asking = { kind: 'move' | 'attach'; folder: string; check: FolderCheck };

/** The demo shows the question of a move: `?datamove`. */
const DEMO_MOVE: Asking | null = !isDesktop && new URLSearchParams(globalThis.location?.search ?? '').has('datamove')
  ? { kind: 'move', folder: 'E:/Henia', check: { problem: null, detail: null, files: 48210, bytes: 112_742_891_520, free: 402_653_184_000 } }
  : null;

function FolderSection({ info }: { info: FolderInfo }) {
  const [asking, setAsking] = useState<Asking | null>(DEMO_MOVE);
  const [checking, setChecking] = useState<'move' | 'attach' | null>(null);
  const fixed = info.source === 'env' || info.source === 'exe';
  const ask = async (kind: 'move' | 'attach') => {
    const folder = await pickFolder(t(kind === 'move' ? 'data.pickMove' : 'data.pickAttach'));
    if (!folder) return;
    setChecking(kind);
    try {
      const check = kind === 'move' ? await dataFolder.checkMove(folder) : await dataFolder.checkAttach(folder);
      setAsking({ kind, folder, check });
    } catch (e) {
      fail(e);
    }
    setChecking(null);
  };
  return (
    <section className="stack data-folder" aria-label={t('data.folder')}>
      <h5 className="caps">{t('data.folder')}</h5>
      <div className="glist">
        <div className="gi">
          <span className="tool-ic k-sea"><Icon name="db" /></span>
          <span className="gi-t">
            <span className="trunc mono sm">{info.path}</span>
            <small>{t(`data.source.${info.source}` as Key)}</small>
          </span>
        </div>
      </div>
      {fixed ? (
        <p className="xs t3">{t('data.fixed')}</p>
      ) : (
        <>
          <p className="xs t2">{t('data.keys')}</p>
          <div className="row gap-2 data-acts">
            <button type="button" className="btn btn-secondary btn-sm" disabled={checking !== null} onClick={() => void ask('move')}>
              {checking === 'move' ? <span className="spin" /> : <Icon name="import" size="sm" />}{t('data.move')}
            </button>
            <button type="button" className="btn btn-ghost btn-sm" disabled={checking !== null} onClick={() => void ask('attach')}>
              {checking === 'attach' ? <span className="spin" /> : <Icon name="folder" size="sm" />}{t('data.attach')}
            </button>
          </div>
        </>
      )}
      {asking && <Confirm asking={asking} current={info.path} onClose={() => setAsking(null)} />}
    </section>
  );
}

function Confirm({ asking, current, onClose }: { asking: Asking; current: string; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const { kind, folder, check } = asking;
  const go = async () => {
    setBusy(true);
    try {
      await (kind === 'move' ? dataFolder.move(folder) : dataFolder.attach(folder));
    } catch (e) {
      fail(e);
      setBusy(false);
    }
  };
  const title = t(kind === 'move' ? 'data.moveTitle' : 'data.attachTitle');
  return (
    <Modal
      title={title}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>{t('common.cancel')}</button>
          {!check.problem && (
            <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void go()}>
              {busy && <span className="spin" />}{t(kind === 'move' ? 'data.moveGo' : 'data.attachGo')}
            </button>
          )}
        </>
      }
    >
      <div className="stack">
        <dl className="data-paths sm">
          <dt className="t3">{t('data.from')}</dt><dd className="mono trunc">{current}</dd>
          <dt className="t3">{t('data.to')}</dt><dd className="mono trunc">{folder}</dd>
        </dl>
        {check.problem ? (
          <p className="alert bad" role="alert"><Icon name="alert" size="sm" /><span>{problemText(check.problem)}</span></p>
        ) : kind === 'move' ? (
          <>
            <p className="sm">{t('data.moveSize', { files: fmtNumber(check.files), size: fmtMemory(check.bytes) })}{check.free !== null && ` ${t('data.free', { size: fmtMemory(check.free) })}`}</p>
            <p className="xs t2">{t('data.moveHow')}</p>
          </>
        ) : (
          <p className="xs t2">{t('data.attachHow')}</p>
        )}
      </div>
    </Modal>
  );
}

type Row = WorkspaceStatus & { size?: WorkspaceSize };

function CopiesSection() {
  const [rows, setRows] = useState<Row[] | null>(null);
  const [sized, setSized] = useState(false);
  const [round, setRound] = useState(0);
  const [asking, setAsking] = useState<{ kind: 'clean' | 'delete'; row?: Row } | null>(null);
  useEffect(() => {
    let live = true;
    Promise.all([transport.request({ type: 'ListWorkspaces' }), transport.request({ type: 'ListOrphanWorkspaces' })]).then(([a, b]) => {
      if (!live) return;
      const known = new Set(a.workspaces.map((w) => w.workspace.id));
      const list: Row[] = [...a.workspaces, ...b.workspaces.filter((w) => !known.has(w.workspace.id))];
      setRows(list);
      transport.request({ type: 'GetWorkspaceSizes' }, SLOW).then((r) => {
        if (!live) return;
        const by = new Map(r.sizes.map((s) => [s.workspace_id, s]));
        setRows((now) => (now ?? list).map((w) => ({ ...w, size: by.get(w.workspace.id) })).sort((x, y) => (y.size?.bytes ?? 0) - (x.size?.bytes ?? 0)));
        setSized(true);
      }, (e) => live && (fail(e), setSized(true)));
    }, (e) => live && (fail(e), setRows([])));
    return () => {
      live = false;
    };
  }, [round]);
  const total = (rows ?? []).reduce((a, r) => a + (r.size?.bytes ?? 0) + (r.size?.history_bytes ?? 0), 0);
  const build = (rows ?? []).reduce((a, r) => a + (r.size?.build_bytes ?? 0), 0);
  return (
    <section className="stack data-copies" aria-label={t('data.copies')}>
      <div className="row gap-2">
        <h5 className="caps grow">{t('data.copies')}</h5>
        {sized && build > 0 && (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => setAsking({ kind: 'clean' })}><Icon name="trash" size="sm" />{t('data.cleanAll')}</button>
        )}
      </div>
      <p className="xs t2">{t('data.copiesNote')}</p>
      {rows === null ? (
        <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>
      ) : rows.length === 0 ? (
        <div className="empty nest set-empty"><span className="ic"><Icon name="copy" /></span><b>{t('data.noCopies')}</b><p>{t('data.noCopiesText')}</p></div>
      ) : (
        <>
          <p className="xs t2" role="status">{sized ? t('data.total', { size: fmtMemory(total), build: fmtMemory(build) }) : <span className="row gap-1"><span className="spin" />{t('data.measuring')}</span>}</p>
          <div className="glist data-list" role="table" aria-label={t('data.copies')}>
            {rows.map((r) => (
              <div key={r.workspace.id} className="gi" role="row">
                <span className="tool-ic k-sea"><Icon name={r.workspace.kind === 'git_worktree' ? 'branch' : 'copy'} /></span>
                <span className="gi-t" role="cell">
                  <span className="trunc">{r.workspace.label}</span>
                  <small className="trunc">
                    {t(r.orphan ? 'data.leftOver' : r.unapplied ? 'data.hasChanges' : 'data.noChanges')}
                    {r.size && (r.size.build_bytes > 0 || r.size.history_bytes > 0) && ` · ${t('data.parts', { build: fmtMemory(r.size.build_bytes), history: fmtMemory(r.size.history_bytes) })}`}
                  </small>
                </span>
                <span className="val" role="cell">
                  <span className="tnum sm data-size">{r.size ? fmtMemory(r.size.bytes + r.size.history_bytes) : sized ? '' : <span className="spin" />}</span>
                  {r.size && r.size.build_bytes > 0 && !r.orphan && (
                    <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAsking({ kind: 'clean', row: r })}>{t('data.clean')}</button>
                  )}
                  {!r.unapplied && (
                    <button type="button" className="btn btn-ghost btn-sm" aria-label={t('data.deleteCopy', { name: r.workspace.label })} onClick={() => setAsking({ kind: 'delete', row: r })}><Icon name="trash" size="sm" /></button>
                  )}
                </span>
              </div>
            ))}
          </div>
        </>
      )}
      {asking && <CopyConfirm kind={asking.kind} row={asking.row} build={build} onClose={(changed) => {
        setAsking(null);
        if (changed) {
          setSized(false);
          setRound((n) => n + 1);
        }
      }} />}
    </section>
  );
}

function CopyConfirm({ kind, row, build, onClose }: { kind: 'clean' | 'delete'; row?: Row; build: number; onClose: (changed: boolean) => void }) {
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const go = async () => {
    setBusy(true);
    try {
      if (kind === 'clean') {
        const r = await transport.request({ type: 'CleanWorkspaceBuild', workspace_id: row?.workspace.id ?? null }, SLOW);
        setDone(t('data.cleaned', { size: fmtMemory(r.freed_bytes) }) + (r.busy.length ? ` ${t('data.busy', { n: fmtNumber(r.busy.length) })}` : ''));
      } else if (row) {
        await transport.request({ type: 'DeleteWorkspace', workspace_id: row.workspace.id, force: false }, SLOW);
        onClose(true);
        return;
      }
    } catch (e) {
      fail(e);
      onClose(true);
      return;
    }
    setBusy(false);
  };
  const size = kind === 'clean' ? fmtMemory(row?.size?.build_bytes ?? build) : fmtMemory((row?.size?.bytes ?? 0) + (row?.size?.history_bytes ?? 0));
  return (
    <Modal
      title={t(kind === 'clean' ? 'data.cleanTitle' : 'data.deleteTitle')}
      onClose={() => onClose(done !== null)}
      footer={
        done !== null ? (
          <button type="button" className="btn btn-primary btn-sm" onClick={() => onClose(true)}>{t('common.close')}</button>
        ) : (
          <>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => onClose(false)}>{t('common.cancel')}</button>
            <button type="button" className={cx('btn btn-sm', kind === 'delete' ? 'btn-danger' : 'btn-primary')} disabled={busy} onClick={() => void go()}>
              {busy && <span className="spin" />}{t(kind === 'clean' ? 'data.cleanGo' : 'data.deleteGo')}
            </button>
          </>
        )
      }
    >
      <div className="stack">
        {done !== null ? (
          <p className="sm" role="status">{done}</p>
        ) : kind === 'clean' ? (
          <>
            <p className="sm">{row ? t('data.cleanOne', { name: row.workspace.label, size }) : t('data.cleanEvery', { size })}</p>
            <p className="xs t2">{t('data.cleanSafe')}</p>
          </>
        ) : (
          <p className="sm">{t('data.deleteText', { name: row?.workspace.label ?? '', size })}</p>
        )}
      </div>
    </Modal>
  );
}
