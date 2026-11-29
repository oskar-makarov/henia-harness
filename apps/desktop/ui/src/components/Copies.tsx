// Isolated copies of the project: the list in the context panel, several attempts at one
// task side by side, and the leftovers found when Henia starts.
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { ApplyOutcome } from '@protocol/ApplyOutcome';
import type { Attempt } from '@protocol/Attempt';
import type { AttemptGroup } from '@protocol/AttemptGroup';
import type { WorkspaceStatus } from '@protocol/WorkspaceStatus';
import type { WorkspaceDiff } from '@protocol/WorkspaceDiff';
import type { MergeItem } from '@protocol/MergeItem';
import type { MergeState } from '@protocol/MergeState';
import { useConflicts } from '../lib/conflicts';
import { transport } from '../transport';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx, fmtCost, fmtDuration, fmtTokens } from '../lib/format';
import { parseDiff } from '../protocol/tools';
import { DiffLines, TermText } from './blocks';
import { Icon, IconButton, Modal } from './ui';

const fail = (e: unknown) => useApp.getState().fail(e);

/** The copies, attempts and merge queue of a session, fetched again when the core says they changed. */
function useCopies(sessionId: string | null) {
  const [copies, setCopies] = useState<WorkspaceStatus[]>([]);
  const [groups, setGroups] = useState<AttemptGroup[]>([]);
  const [queue, setQueue] = useState<MergeItem[]>([]);
  const [auto, setAuto] = useState(false);
  const [version, setVersion] = useState(0);
  const reload = useCallback(() => setVersion((v) => v + 1), []);
  useEffect(() => {
    if (!sessionId) return;
    let live = true;
    const load = () =>
      Promise.all([
        transport.request({ type: 'ListWorkspaces', session_id: sessionId }),
        transport.request({ type: 'ListAttempts', session_id: sessionId }),
        transport.request({ type: 'ListMergeQueue', session_id: sessionId }),
      ]).then(([w, g, q]) => {
        if (!live) return;
        setCopies(w.workspaces);
        setGroups(g.groups);
        setQueue(q.items);
        setAuto(q.auto);
      }, fail);
    void load();
    const off = transport.subscribe((id, e) => {
      if (id !== sessionId) return;
      if (e.type === 'AttemptsUpdated') setGroups((list) => (list.some((g) => g.id === e.group.id) ? list.map((g) => (g.id === e.group.id ? e.group : g)) : [...list, e.group]));
      if (e.type === 'WorkspacesChanged') void load();
      if (e.type === 'MergeUpdated') setQueue((list) => (list.some((i) => i.id === e.item.id) ? list.map((i) => (i.id === e.item.id ? e.item : i)) : [...list, e.item]));
    });
    return () => {
      live = false;
      off();
    };
  }, [sessionId, version]);
  return { copies, groups, queue, auto, setAuto, setQueue, reload };
}

const ACTIVE: MergeState[] = ['waiting', 'merging', 'verifying'];

const MERGE_STATE: Record<MergeState, { key: Key; cls: string }> = {
  waiting: { key: 'merge.state.waiting', cls: '' },
  merging: { key: 'merge.state.merging', cls: 'run' },
  verifying: { key: 'merge.state.verifying', cls: 'run' },
  merged: { key: 'merge.state.merged', cls: 'ok' },
  failed: { key: 'merge.state.failed', cls: 'bad' },
  conflict: { key: 'merge.state.conflict', cls: 'warn' },
};

/** One branch in the merge queue: its state, what to decide, the log on demand. */
function MergeRow({ item, onRemoved, onFiles }: { item: MergeItem; onRemoved: () => void; onFiles: () => void }) {
  const [log, setLog] = useState(false);
  const [busy, setBusy] = useState(false);
  const state = MERGE_STATE[item.state];
  const live = item.state === 'merging' || item.state === 'verifying';
  const act = async (run: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await run();
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  const retry = () => act(() => transport.request({ type: 'RetryMerge', item_id: item.id }));
  const remove = () => act(async () => {
    await transport.request({ type: 'RemoveMerge', item_id: item.id });
    onRemoved();
  });
  const byAgent = () => act(() => transport.request({ type: 'ResolveMerge', item_id: item.id, resolver: 'agent' }));
  const byMe = () => act(async () => {
    const r = await transport.request({ type: 'ResolveMerge', item_id: item.id, resolver: 'user' });
    useConflicts.getState().show({ root: r.root, files: r.files, label: item.label, itemId: item.id });
    onFiles();
  });
  return (
    <div className="cp-item mq-item" data-state={item.state}>
      <div className="srow">
        <span className="tool-ic k-sea"><Icon name="branch" /></span>
        <span className="srow-m">
          <span className="trunc med">{item.label}</span>
          <small className="trunc mono">{t('merge.into', { branch: item.branch, target: item.target })}</small>
        </span>
        <span className="srow-a">
          <span className={cx('badge', state.cls)}>{live && <span className="spin" />}{t(state.key)}</span>
          <IconButton small label={log ? t('merge.hideLog') : t('merge.log')} icon="list" pressed={log} disabled={!item.log.length} onClick={() => setLog(!log)} />
          {(item.state === 'failed' || (item.state === 'conflict' && item.resolver === 'user')) && <IconButton small label={t('merge.retry')} icon="refresh" disabled={busy} onClick={() => void retry()} />}
          <IconButton small label={t('merge.remove')} icon="x" disabled={busy || live} onClick={() => void remove()} />
        </span>
      </div>
      {item.state === 'conflict' && (
        <div className="alert warn cp-out">
          <Icon name="alert" />
          <div className="grow cp-stack">
            <b>{t('merge.conflict', { count: item.conflicts.length })}</b>
            <ul className="cp-files">{item.conflicts.map((f) => <li key={f} className="mono trunc">{f}</li>)}</ul>
            {item.resolver === 'agent' ? (
              <small className="t3">{t('merge.resolvingAgent')}</small>
            ) : item.resolver === 'user' ? (
              <small className="t3">{t('merge.resolvingUser')}</small>
            ) : (
              <small className="t3">{t('merge.decide')}</small>
            )}
            <div className="row gap-1 wrap">
              <button type="button" className="btn btn-secondary btn-sm" disabled={busy || item.resolver === 'agent'} onClick={() => void byAgent()}><Icon name="chat" size="sm" />{t('merge.resolveAgent')}</button>
              <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => void byMe()}><Icon name="file" size="sm" />{t('merge.resolveUser')}</button>
            </div>
          </div>
        </div>
      )}
      {item.state === 'failed' && item.error && (
        <div className="alert bad cp-out">
          <Icon name="x" />
          <div className="grow cp-stack">
            <b className="mq-err">{item.verify && !item.verify.passed ? t('merge.verifyFailed', { command: item.verify.command }) : item.error}</b>
            {item.verify && !item.verify.passed && (
              <details className="disc">
                <summary><Icon name="right" size="sm" />{t('merge.verifyOutput')}</summary>
                <pre className="term sunk scroll cmp-out"><TermText text={item.verify.output} ok="o" /></pre>
              </details>
            )}
          </div>
        </div>
      )}
      {item.state === 'merged' && (
        <small className="t3 mq-done">
          {item.commit && t('merge.commit', { commit: item.commit.slice(0, 9) })}
          {item.regenerated.length > 0 && ` · ${t('merge.regenerated', { files: item.regenerated.join(', ') })}`}
          {item.verify && ` · ${t('merge.verified', { command: item.verify.command })}`}
        </small>
      )}
      {log && <pre className="term sunk scroll mq-log">{item.log.join('\n')}</pre>}
    </div>
  );
}

/** The merge queue of the session: its items and whether finished copies queue by themselves. */
function MergeQueue({ sessionId, queue, auto, onAuto, onRemoved, onFiles }: { sessionId: string; queue: MergeItem[]; auto: boolean; onAuto: (on: boolean) => void; onRemoved: (id: string) => void; onFiles: () => void }) {
  const toggle = (on: boolean) => {
    onAuto(on);
    transport.request({ type: 'SetAutoMerge', session_id: sessionId, enabled: on }).catch(fail);
  };
  const waiting = queue.filter((i) => ACTIVE.includes(i.state)).length;
  return (
    <section className="mq" aria-label={t('merge.title')}>
      <div className="row gap-2 cp-h">
        <span className="caps">{t('merge.title')}</span>
        {waiting > 0 && <span className="xs t3 trunc">{t('merge.inLine', { count: waiting })}</span>}
      </div>
      <label className="mq-auto">
        <span className="xs t2 trunc">{t('merge.auto')}</span>
        <button type="button" role="switch" aria-checked={auto} aria-label={t('merge.auto')} className={cx('sw-t', auto && 'on')} onClick={() => toggle(!auto)} />
      </label>
      {queue.length === 0 ? <p className="xs t3 mq-empty">{t('merge.empty')}</p> : queue.map((i) => <MergeRow key={i.id} item={i} onRemoved={() => onRemoved(i.id)} onFiles={onFiles} />)}
      <p className="xs t3 mq-note">{t('merge.note')}</p>
    </section>
  );
}

/** What applying said, shown under the copy or the attempt it belongs to. */
function Outcome({ outcome, onMarkers, onDelete }: { outcome: ApplyOutcome; onMarkers: () => void; onDelete?: () => void }) {
  if (outcome.kind === 'conflicts') {
    return (
      <div className="alert warn cp-out">
        <Icon name="alert" />
        <div className="grow cp-stack">
          <b>{t('copies.conflicts', { count: outcome.files.length })}</b>
          <ul className="cp-files">{outcome.files.map((f) => <li key={f} className="mono trunc">{f}</li>)}</ul>
          <small className="t3">{t('copies.markersNote')}</small>
          <div><button type="button" className="btn btn-secondary btn-sm" onClick={onMarkers}>{t('copies.withMarkers')}</button></div>
        </div>
      </div>
    );
  }
  return (
    <div className={cx('alert cp-out', outcome.conflicts.length || outcome.skipped.length ? 'warn' : 'ok')}>
      <Icon name={outcome.conflicts.length ? 'alert' : 'check'} />
      <div className="grow cp-stack">
        <b>{t('copies.appliedFiles', { count: outcome.files.length })}</b>
        {outcome.conflicts.length > 0 && <small>{t('copies.withMarkersIn', { count: outcome.conflicts.length })} <span className="mono">{outcome.conflicts.join(', ')}</span></small>}
        {outcome.skipped.length > 0 && <small>{t('copies.skipped', { count: outcome.skipped.length })} <span className="mono">{outcome.skipped.join(', ')}</span></small>}
        {onDelete && (
          <div className="row gap-1 cp-ask">
            <small className="grow">{t('copies.deleteNow')}</small>
            <button type="button" className="btn btn-secondary btn-sm" onClick={onDelete}>{t('copies.deleteConfirm')}</button>
          </div>
        )}
      </div>
    </div>
  );
}

function DeleteCopy({ copy, onClose, onDeleted }: { copy: WorkspaceStatus; onClose: () => void; onDeleted: () => void }) {
  const [busy, setBusy] = useState(false);
  const remove = async () => {
    setBusy(true);
    try {
      await transport.request({ type: 'DeleteWorkspace', workspace_id: copy.workspace.id, force: copy.unapplied });
      onDeleted();
    } catch (e) {
      fail(e);
    }
    setBusy(false);
    onClose();
  };
  return (
    <Modal
      title={t('copies.deleteTitle', { label: copy.workspace.label })}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>{t('copies.keep')}</button>
          <button type="button" className={cx('btn btn-sm', copy.unapplied ? 'btn-danger' : 'btn-primary')} disabled={busy} onClick={() => void remove()}>
            {busy && <span className="spin" />}{t('copies.deleteConfirm')}
          </button>
        </>
      }
    >
      <p className="t2">{t(copy.unapplied ? 'copies.deleteUnapplied' : 'copies.deleteClean')}</p>
      <p className="xs t3 mono trunc">{copy.workspace.path}</p>
    </Modal>
  );
}

/** The files a diff touches, each with its kind of change and its line counts. */
function DiffFiles({ files }: { files: WorkspaceDiff['files'] }) {
  return (
    <ul className="cmp-files">
      {files.map((f) => (
        <li key={f.path} className="row gap-1">
          <span className={cx('fst', f.change === 'added' ? 'add' : f.change === 'deleted' ? 'del' : 'accc')}>{f.change === 'added' ? t('changes.addedShort') : f.change === 'deleted' ? t('copies.deletedShort') : t('changes.modifiedShort')}</span>
          <span className="mono trunc grow">{f.path}</span>
          {f.insertions !== null && <span className="xs num"><span className="add">+{f.insertions}</span> <span className="del">-{f.deletions}</span></span>}
        </li>
      ))}
    </ul>
  );
}

/**
 * What a copy changed against the state it was made from, line by line, before it is
 * applied. Read only on request: the core commits in the copy to read it, and refuses
 * while the copy's session is still working.
 */
export function CopyDiff({ copy, onClose }: { copy: WorkspaceStatus; onClose: () => void }) {
  const [diff, setDiff] = useState<WorkspaceDiff | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [version, setVersion] = useState(0);
  const id = copy.workspace.id;
  useEffect(() => {
    let live = true;
    transport.request({ type: 'GetWorkspaceDiff', workspace_id: id }).then(
      (r) => live && setDiff(r.diff),
      (e: unknown) => live && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => {
      live = false;
    };
  }, [id, version]);
  const retry = () => {
    setError(null);
    setDiff(null);
    setVersion((v) => v + 1);
  };
  const parsed = useMemo(() => (diff ? parseDiff(diff.patch) : null), [diff]);
  const w = copy.workspace;
  return (
    <Modal title={t('copies.diffTitle', { label: w.label })} className="cp-diff" onClose={onClose} footer={<button type="button" className="btn btn-secondary btn-sm" data-autofocus onClick={onClose}>{t('common.close')}</button>}>
      <div className="cp-diff-b">
        <p className="xs t3 trunc">{w.kind === 'git_worktree' ? t('copies.worktree', { branch: w.branch ?? '' }) : t('copies.plain')}{w.base_commit && ' · ' + t('copies.diffBase', { commit: w.base_commit.slice(0, 9) })}</p>
        {error ? (
          <div className="alert warn" role="alert">
            <Icon name="alert" />
            <div className="grow cp-stack">
              <b className="mq-err">{error}</b>
              <div><button type="button" className="btn btn-secondary btn-sm" onClick={retry}><Icon name="refresh" size="sm" />{t('copies.diffRetry')}</button></div>
            </div>
          </div>
        ) : !diff ? (
          <p className="row gap-1 t3 xs"><span className="spin" />{t('copies.diffLoading')}</p>
        ) : diff.files.length === 0 ? (
          <p className="t3">{t('copies.diffEmpty')}</p>
        ) : (
          <>
            <div className="cmp-stat">
              <Icon name="diff" size="sm" />
              <span className="grow">
                <b>{t('copies.changed', { count: diff.files.length })}</b>
                <small><span className="add num">+{diff.insertions}</span> <span className="del num">-{diff.deletions}</span></small>
              </span>
            </div>
            <DiffFiles files={diff.files} />
            {parsed && parsed.lines.length > 0 && <div className="diff sunk scroll cmp-diff cp-diff-lines" aria-label={t('attempts.files')}><DiffLines lines={parsed.lines} /></div>}
            {diff.truncated && <small className="t3">{t('attempts.truncated')}</small>}
          </>
        )}
      </div>
    </Modal>
  );
}

function CopyRow({ copy, outcome, queued, onApply, onQueue, onDiff, onDelete }: { copy: WorkspaceStatus; outcome?: ApplyOutcome; queued: boolean; onApply: (markers: boolean) => void; onQueue: () => void; onDiff: () => void; onDelete: () => void }) {
  const w = copy.workspace;
  const state = !copy.exists ? 'copies.missing' : copy.unapplied ? 'copies.notApplied' : w.applied_at ? 'copies.applied' : 'copies.noChanges';
  return (
    <div className="cp-item">
      <div className="srow">
        <span className="tool-ic k-sea"><Icon name={w.kind === 'git_worktree' ? 'branch' : 'copy'} /></span>
        <span className="srow-m">
          <span className="trunc med">{w.label}</span>
          <small className="trunc">
            {w.kind === 'git_worktree' ? t('copies.worktree', { branch: w.branch ?? '' }) : t('copies.plain')}
            {copy.changed_files > 0 && ' · ' + t('copies.changed', { count: copy.changed_files })}
          </small>
        </span>
        <span className="srow-a">
          <span className={cx('badge', copy.unapplied ? 'warn' : w.applied_at ? 'ok' : '')}>{t(state as Key)}</span>
          <IconButton small label={t('copies.diff')} icon="diff" disabled={!copy.exists || copy.changed_files === 0} onClick={onDiff} />
          {w.kind === 'git_worktree' && <IconButton small label={queued ? t('merge.queued') : t('merge.queue')} icon="queue" disabled={!copy.exists || !copy.unapplied || queued} onClick={onQueue} />}
          <IconButton small label={t('copies.apply')} icon="down-to" disabled={!copy.exists || !copy.unapplied} onClick={() => onApply(false)} />
          <IconButton small label={t('copies.delete')} icon="trash" onClick={onDelete} />
        </span>
      </div>
      {outcome && <Outcome outcome={outcome} onMarkers={() => onApply(true)} onDelete={outcome.kind === 'applied' ? onDelete : undefined} />}
    </div>
  );
}

function NewAttempts({ onDone }: { onDone: (group: AttemptGroup | null) => void }) {
  const sessionId = useApp((s) => s.activeId);
  const [task, setTask] = useState('');
  const [count, setCount] = useState(3);
  const [check, setCheck] = useState('');
  const [carry, setCarry] = useState(false);
  const [deleteOthers, setDeleteOthers] = useState(true);
  const [busy, setBusy] = useState(false);
  const start = async () => {
    if (!sessionId) return;
    setBusy(true);
    try {
      const { group } = await transport.request({ type: 'StartAttempts', session_id: sessionId, task: task.trim(), count, check_command: check.trim() || null, targets: [], carry_changes: carry, delete_others: deleteOthers });
      onDone(group);
    } catch (e) {
      fail(e);
      setBusy(false);
    }
  };
  return (
    <div className="sched-form cp-form">
      <label className="field">
        <span className="label">{t('attempts.task')}</span>
        <textarea className="input" rows={4} value={task} placeholder={t('attempts.taskHint')} onChange={(e) => setTask(e.target.value)} />
      </label>
      <div className="field">
        <span className="label">{t('attempts.count')}</span>
        <div className="seg" role="group" aria-label={t('attempts.count')}>
          {[2, 3, 4].map((n) => <button key={n} type="button" className={cx(count === n && 'on')} aria-pressed={count === n} onClick={() => setCount(n)}>{n}</button>)}
        </div>
      </div>
      <label className="field">
        <span className="label">{t('attempts.check')}</span>
        <input className="input mono" value={check} placeholder={t('attempts.checkExample')} onChange={(e) => setCheck(e.target.value)} />
        <span className="hint">{t('attempts.checkHint')}</span>
      </label>
      <label className="cp-check">
        <input type="checkbox" className="cb-native" checked={carry} onChange={(e) => setCarry(e.target.checked)} />
        <span>{t('copies.carry')}</span>
      </label>
      <label className="cp-check">
        <input type="checkbox" className="cb-native" checked={deleteOthers} onChange={(e) => setDeleteOthers(e.target.checked)} />
        <span>{t('attempts.deleteOthers')}</span>
      </label>
      <div className="sched-f">
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => onDone(null)}>{t('copies.cancel')}</button>
        <span className="grow" />
        <button type="button" className="btn btn-primary btn-sm" disabled={!task.trim() || busy} onClick={() => void start()}>
          {busy && <span className="spin" />}{t('attempts.start')}
        </button>
      </div>
    </div>
  );
}

/**
 * A compact mark in the session header, there only while the session has copies or
 * attempts. A click opens the list; the comparison opens from it.
 */
export function CopiesChip() {
  const sessionId = useApp((s) => s.activeId);
  const { copies, groups, queue, auto, setAuto, setQueue, reload } = useCopies(sessionId);
  const [listOpen, setListOpen] = useState(false);
  const [comparing, setComparing] = useState<string | null>(null);
  const [deleting, setDeleting] = useState<WorkspaceStatus | null>(null);
  const [viewing, setViewing] = useState<WorkspaceStatus | null>(null);
  const [outcomes, setOutcomes] = useState<Record<string, ApplyOutcome>>({});
  const open = groups.filter((g) => !g.closed && !g.applied);
  const loose = copies.filter((c) => !c.workspace.attempt_group_id || !open.some((g) => g.id === c.workspace.attempt_group_id));
  if (!open.length && !copies.length && !queue.length) return null;
  const attempts = open.reduce((n, g) => n + g.attempts.length, 0);
  // Every attempt of a group has finished: the comparison is waiting for the user.
  const ready = open.some((g) => g.attempts.length > 0 && g.attempts.every((a) => a.state !== 'running' && a.state !== 'checking'));
  const label = ready ? t('attempts.ready') : attempts ? t('copies.chipAttempts', { count: attempts }) : copies.length ? t('copies.chipCopies', { count: copies.length }) : t('merge.chip', { count: queue.length });
  const queueCopy = async (copy: WorkspaceStatus) => {
    try {
      const { item } = await transport.request({ type: 'QueueMerge', workspace_id: copy.workspace.id, target: null });
      setQueue((list) => (list.some((i) => i.id === item.id) ? list.map((i) => (i.id === item.id ? item : i)) : [...list, item]));
    } catch (e) {
      fail(e);
    }
  };
  const inLine = (copy: WorkspaceStatus) => queue.some((i) => i.workspace_id === copy.workspace.id && ACTIVE.includes(i.state));
  const apply = async (copy: WorkspaceStatus, markers: boolean) => {
    try {
      const { outcome } = await transport.request({ type: 'ApplyWorkspace', workspace_id: copy.workspace.id, with_conflicts: markers });
      setOutcomes((o) => ({ ...o, [copy.workspace.id]: outcome }));
      reload();
    } catch (e) {
      fail(e);
    }
  };
  const group = groups.find((g) => g.id === comparing);
  return (
    <>
      <button type="button" className={cx('chip cp-chip', ready && 'is-ready')} aria-haspopup="dialog" data-tip={t('copies.title')} onClick={() => (open.length === 1 && !loose.length ? setComparing(open[0].id) : setListOpen(true))}>
        <Icon name={ready ? 'check' : 'branch'} />{label}
      </button>
      {listOpen && !group && (
        <Modal title={t('copies.title')} onClose={() => setListOpen(false)}>
          <div className="rp-files cp-list">
            {open.length > 0 && <div className="caps cp-h">{t('copies.attempts')}</div>}
            {open.map((g) => {
              const done = g.attempts.filter((x) => x.state !== 'running' && x.state !== 'checking').length;
              return (
                <div key={g.id} className="srow cp-group">
                  <span className="tool-ic k-sea"><Icon name="layers" /></span>
                  <span className="srow-m">
                    <span className="trunc med">{g.task}</span>
                    <small className="trunc">{t('copies.attemptsSummary', { count: g.attempts.length, done })}</small>
                  </span>
                  <span className="srow-a"><button type="button" className="btn btn-secondary btn-sm" onClick={() => setComparing(g.id)}>{t('copies.compare')}</button></span>
                </div>
              );
            })}
            {loose.length > 0 && <div className="caps cp-h">{t('copies.list')}</div>}
            {loose.map((c) => <CopyRow key={c.workspace.id} copy={c} outcome={outcomes[c.workspace.id]} queued={inLine(c)} onApply={(m) => void apply(c, m)} onQueue={() => void queueCopy(c)} onDiff={() => setViewing(c)} onDelete={() => setDeleting(c)} />)}
            {sessionId && (copies.some((c) => c.workspace.kind === 'git_worktree') || queue.length > 0) && (
              <MergeQueue sessionId={sessionId} queue={queue} auto={auto} onAuto={setAuto} onRemoved={(id) => setQueue((list) => list.filter((i) => i.id !== id))} onFiles={() => setListOpen(false)} />
            )}
          </div>
        </Modal>
      )}
      {group && <AttemptsCompare group={group} copies={copies} onClose={() => setComparing(null)} />}
      {deleting && <DeleteCopy copy={deleting} onClose={() => setDeleting(null)} onDeleted={reload} />}
      {viewing && <CopyDiff copy={viewing} onClose={() => setViewing(null)} />}
    </>
  );
}

/** Starts several attempts at a task from the launch menu. */
export function NewAttemptsDialog({ onClose }: { onClose: () => void }) {
  return (
    <Modal title={t('copies.newAttempts')} onClose={onClose}>
      <NewAttempts onDone={onClose} />
    </Modal>
  );
}

/** A subsession of the active session in its own copy, opened at once. */
export async function startIsolatedSubsession() {
  const sessionId = useApp.getState().activeId;
  if (!sessionId) return;
  try {
    const { session } = await transport.request({ type: 'CreateIsolatedSubsession', parent_id: sessionId, target: null, carry_changes: false });
    await useApp.getState().open(session.info.id);
  } catch (e) {
    fail(e);
  }
}

const STATE_KEY: Record<Attempt['state'], Key> = {
  running: 'attempts.state.running',
  checking: 'attempts.state.checking',
  done: 'attempts.state.done',
  failed: 'attempts.state.failed',
  stopped: 'attempts.state.stopped',
};

/**
 * A remark to one finished attempt. It works on in its own copy and is checked again; the
 * comparison shows its new diff, and Apply takes it when it is right.
 */
function Remark({ group, attempt, disabled }: { group: AttemptGroup; attempt: Attempt; disabled: boolean }) {
  const [open, setOpen] = useState(false);
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  if (!open) {
    return (
      <button type="button" className="btn btn-ghost btn-sm" disabled={disabled} onClick={() => setOpen(true)}>
        <Icon name="chat" size="sm" />{t('attempts.remark')}
      </button>
    );
  }
  const send = async () => {
    setBusy(true);
    try {
      await transport.request({ type: 'ReviseAttempt', group_id: group.id, workspace_id: attempt.workspace_id, note: note.trim() });
      setNote('');
      setOpen(false);
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  return (
    <div className="cmp-remark">
      <textarea className="input" rows={3} autoFocus value={note} aria-label={t('attempts.remark')} placeholder={t('attempts.remarkHint')} onChange={(e) => setNote(e.target.value)} />
      <div className="row gap-1">
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setOpen(false)}>{t('common.cancel')}</button>
        <span className="grow" />
        <button type="button" className="btn btn-secondary btn-sm" disabled={!note.trim() || busy || disabled} onClick={() => void send()}>
          {busy && <span className="spin" />}{t('attempts.sendRemark')}
        </button>
      </div>
    </div>
  );
}

function AttemptColumn({ group, attempt, exists, outcome, onApply }: { group: AttemptGroup; attempt: Attempt; exists: boolean; outcome?: ApplyOutcome; onApply: (markers: boolean) => void }) {
  const parsed = useMemo(() => (attempt.diff ? parseDiff(attempt.diff.patch) : null), [attempt.diff]);
  const live = attempt.state === 'running' || attempt.state === 'checking';
  const applied = group.applied === attempt.workspace_id;
  const check = attempt.check;
  return (
    <section className={cx('cmp-col', applied && 'on')} aria-label={attempt.label}>
      <header className="cmp-h">
        <span className="grow cp-stack tight">
          <b className="med">{attempt.label}</b>
          <small className="t3 trunc">{attempt.engine}</small>
        </span>
        <span className={cx('badge', live ? 'run' : attempt.state === 'done' ? 'ok' : 'bad')}>{live && <span className="spin" />}{t(STATE_KEY[attempt.state])}</span>
      </header>
      <div className="cmp-stats">
        <div className={cx('cmp-stat', check ? (check.passed ? 'ok' : 'bad') : '')}>
          <Icon name={check ? (check.passed ? 'check' : 'x') : 'term'} size="sm" />
          <span className="grow">
            <b>{check ? t(check.passed ? 'attempts.checkPassed' : 'attempts.checkFailed') : group.check_command ? t('attempts.checkPending') : t('attempts.checkNone')}</b>
            {check && <small className="t3">{fmtDuration(check.duration_ms)}{check.exit_code !== null && ' · ' + t('attempts.exit', { code: check.exit_code })}</small>}
          </span>
        </div>
        <div className="cmp-stat">
          <Icon name="wallet" size="sm" />
          <span className="grow"><b className="num">{fmtCost(attempt.cost_usd)}</b><small className="t3">{t('attempts.tokens', { tokens: fmtTokens(attempt.tokens) })}</small></span>
        </div>
        <div className="cmp-stat">
          <Icon name="diff" size="sm" />
          <span className="grow">
            <b>{attempt.diff ? t('copies.changed', { count: attempt.diff.files.length }) : t(live ? 'attempts.running' : 'attempts.noDiff')}</b>
            {attempt.diff && <small><span className="add num">+{attempt.diff.insertions}</span> <span className="del num">-{attempt.diff.deletions}</span></small>}
          </span>
        </div>
      </div>
      {attempt.diff && attempt.diff.files.length > 0 && <DiffFiles files={attempt.diff.files} />}
      {parsed && parsed.lines.length > 0 && <div className="diff sunk scroll cmp-diff" aria-label={t('attempts.files')}><DiffLines lines={parsed.lines} /></div>}
      {attempt.diff?.truncated && <small className="t3">{t('attempts.truncated')}</small>}
      {check && (
        <details className="disc cmp-more">
          <summary><Icon name="right" size="sm" />{t('attempts.checkOutput')}</summary>
          <pre className="term sunk scroll cmp-out"><TermText text={check.output} ok="o" /></pre>
        </details>
      )}
      {attempt.report && (
        <details className="disc cmp-more">
          <summary><Icon name="right" size="sm" />{t('attempts.report')}</summary>
          <p className="t2 cmp-report">{attempt.report}</p>
        </details>
      )}
      <div className="grow" />
      {outcome && <Outcome outcome={outcome} onMarkers={() => onApply(true)} />}
      {!group.applied && <Remark group={group} attempt={attempt} disabled={live || !exists} />}
      <button type="button" className={cx('btn btn-sm', applied ? 'btn-secondary' : 'btn-primary')} disabled={live || applied || !exists || !attempt.diff?.files.length || !!group.applied} onClick={() => onApply(false)}>
        {applied ? <><Icon name="check" size="sm" />{t('attempts.applied')}</> : t('attempts.apply')}
      </button>
    </section>
  );
}

/** The attempts of one group side by side, with one button to apply the best. */
export function AttemptsCompare({ group, copies, onClose }: { group: AttemptGroup; copies: WorkspaceStatus[]; onClose: () => void }) {
  const [outcomes, setOutcomes] = useState<Record<string, ApplyOutcome>>({});
  const [busy, setBusy] = useState(false);
  const apply = async (workspace_id: string, markers: boolean) => {
    try {
      const { outcome } = await transport.request({ type: 'ApplyAttempt', group_id: group.id, workspace_id, with_conflicts: markers });
      if (outcome.kind === 'applied' && !outcome.conflicts.length && !outcome.skipped.length) {
        onClose();
        return;
      }
      setOutcomes((o) => ({ ...o, [workspace_id]: outcome }));
    } catch (e) {
      fail(e);
    }
  };
  const discard = async () => {
    setBusy(true);
    try {
      await transport.request({ type: 'DiscardAttempts', group_id: group.id });
      onClose();
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  return (
    <Modal
      title={t('attempts.title')}
      onClose={onClose}
      footer={
        <>
          <span className="xs t3 grow">{t('attempts.discardNote')}</span>
          <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => void discard()}><Icon name="trash" size="sm" />{t('attempts.discard')}</button>
          <button type="button" className="btn btn-secondary btn-sm" onClick={onClose}>{t('common.close')}</button>
        </>
      }
    >
      <div className="cmp-task">
        <p className="t2">{group.task}</p>
        {group.check_command && <span className="chip mono"><Icon name="term" size="sm" />{group.check_command}</span>}
      </div>
      <div className="cmp" style={{ ['--n' as string]: group.attempts.length }}>
        {group.attempts.map((a) => (
          <AttemptColumn
            key={a.workspace_id}
            group={group}
            attempt={a}
            exists={copies.some((c) => c.workspace.id === a.workspace_id && c.exists)}
            outcome={outcomes[a.workspace_id]}
            onApply={(m) => void apply(a.workspace_id, m)}
          />
        ))}
      </div>
    </Modal>
  );
}

/** Asks once after start what to do with copies left from earlier work. */
export function OrphanCopies() {
  const [found, setFound] = useState<WorkspaceStatus[]>([]);
  const [busy, setBusy] = useState(false);
  const [kept, setKept] = useState<number | null>(null);
  useEffect(() => {
    let live = true;
    transport.request({ type: 'ListOrphanWorkspaces' }).then((r) => live && setFound(r.workspaces), () => undefined);
    return () => {
      live = false;
    };
  }, []);
  if (!found.length) return null;
  const close = () => setFound([]);
  const clean = async () => {
    setBusy(true);
    try {
      const r = await transport.request({ type: 'CleanOrphanWorkspaces' });
      if (r.kept.length) setKept(r.kept.length);
      else close();
    } catch (e) {
      fail(e);
      close();
    }
    setBusy(false);
  };
  return (
    <Modal
      title={t('orphans.title')}
      onClose={close}
      footer={
        kept === null ? (
          <>
            <button type="button" className="btn btn-ghost btn-sm" onClick={close}>{t('orphans.keep')}</button>
            <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void clean()}>{busy && <span className="spin" />}{t('orphans.clean')}</button>
          </>
        ) : (
          <button type="button" className="btn btn-primary btn-sm" onClick={close}>{t('common.close')}</button>
        )
      }
    >
      <div className="stack orphans">
        <p className="t2">{kept === null ? t('orphans.text') : t('orphans.done', { count: kept })}</p>
        <div className="rp-files">
          {found.map((c) => (
            <div key={c.workspace.id} className="srow">
              <span className="tool-ic k-sea"><Icon name={c.workspace.kind === 'git_worktree' ? 'branch' : 'copy'} /></span>
              <span className="srow-m">
                <span className="trunc med">{c.workspace.label}</span>
                <small className="trunc mono">{c.workspace.origin_path || c.workspace.path}</small>
              </span>
              <span className={cx('badge', c.unapplied ? 'warn' : '')}>{t(c.unapplied ? 'orphans.hasChanges' : 'orphans.noChanges')}</span>
            </div>
          ))}
        </div>
      </div>
    </Modal>
  );
}
