// The pull request of the session: a chip in the header while there is one, its state with
// the two things to hand to the agent, and the window where a new one is written. Nothing is
// committed, pushed or created before the button of that window.
import { useCallback, useEffect, useMemo, useState } from 'react';
import type { PullRequestBlock } from '@protocol/PullRequestBlock';
import type { PullRequestDraft } from '@protocol/PullRequestDraft';
import type { PullRequestFix } from '@protocol/PullRequestFix';
import type { PullRequestTexts } from '@protocol/PullRequestTexts';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { fmtAgo, t } from '../i18n';
import { cx } from '../lib/format';
import { BLOCK, checksText, isOpen, pullBody, pullStatus, usePulls, watchPull } from '../lib/pull';
import { useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { openUrl } from './MemoryCard';
import { CopyButton, Icon, IconButton, Modal } from './ui';
import '../styles/pull.css';

const errorText = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** In the header of the session, only while its branch has a pull request. */
export function PullChip({ session }: { session: string }) {
  const pull = usePulls((s) => s.views[session]?.pull);
  const dialog = usePulls((s) => (s.dialog?.session === session ? s.dialog.kind : null));
  const { show, close } = usePulls.getState();
  useEffect(() => watchPull(session), [session]);
  const status = pull && pullStatus(pull);
  return (
    <>
      {status && (
        <button type="button" className={cx('chip pr-chip', status.tone)} aria-haspopup="dialog" aria-label={`${t('pull.title', { n: pull.number })}: ${status.text}`} data-tip={pull.title} onClick={() => show(session, 'details')}>
          <Icon name="pull" /><span className="num" dir="ltr">#{pull.number}</span><span className="pr-word">{status.text}</span><Icon name={status.icon} size="xs" className="pr-mark" />
        </button>
      )}
      {dialog === 'details' && pull && <PullDetails session={session} onClose={close} />}
      {dialog === 'compose' && !remoteClient && <PullCompose session={session} onClose={close} />}
    </>
  );
}

function Blocked({ block, onRetry }: { block: PullRequestBlock; onRetry?: () => void }) {
  const b = BLOCK[block];
  return (
    <div className="alert warn" role="alert">
      <Icon name="alert" />
      <div className="grow">
        <b>{t(b.title)}</b>
        <p>{t(b.text)}</p>
        {b.command && <div className="pr-cmd"><code className="mono" dir="ltr">{b.command}</code><CopyButton text={b.command} /></div>}
        {(onRetry || b.url) && (
          <div className="acts">
            {b.url && <button type="button" className="btn btn-secondary btn-sm" onClick={() => openUrl(b.url!)}><Icon name="ext" size="sm" />{t('pull.getGh')}</button>}
            {onRetry && <button type="button" className="btn btn-secondary btn-sm" autoFocus onClick={onRetry}><Icon name="refresh" size="sm" />{t('pull.again')}</button>}
          </div>
        )}
      </div>
    </div>
  );
}

function PullDetails({ session, onClose }: { session: string; onClose: () => void }) {
  const view = usePulls((s) => s.views[session]);
  const { look, show } = usePulls.getState();
  const [busy, setBusy] = useState<PullRequestFix | 'look' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const pull = view.pull!;
  const status = pullStatus(pull);
  const open = isOpen(pull);
  const refresh = async () => { setBusy('look'); await look(session, true); setBusy(null); };
  const give = async (what: PullRequestFix) => {
    setBusy(what);
    setError(null);
    try {
      await transport.request({ type: 'FixPullRequest', session_id: session, what });
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy(null);
    }
  };
  const act = (what: PullRequestFix, label: string) => open && !remoteClient && (
    <button type="button" className="btn btn-secondary btn-sm" disabled={!!busy} onClick={() => void give(what)}>
      {busy === what ? <span className="spin" /> : <Icon name="arrow" size="sm" />}{label}
    </button>
  );
  const behind = open && (view.ahead > 0 || view.changed > 0);
  return (
    <Modal title={t('pull.title', { n: pull.number })} className="pr" onClose={onClose}>
      <div className="pr-stack">
        <div className="pr-top">
          <p className="pr-name"><bdi>{pull.title}</bdi></p>
          <p className="pr-meta">
            <span className={cx('badge', status.tone)}><Icon name={status.icon} />{status.text}</span>
            <bdi className="mono">{pull.repo}</bdi>
            <span className="mono pr-way"><bdi>{pull.branch}</bdi><Icon name="right" size="xs" /><bdi>{pull.base}</bdi></span>
          </p>
        </div>
        {view.block && <Blocked block={view.block} />}
        {(error ?? view.error) && <div className="alert bad" role="alert"><Icon name="alert" /><p className="grow pr-err">{error ?? view.error}</p></div>}
        <section className="pr-sec">
          <div className="pr-h"><h5>{t('pull.checks')}</h5><span className="grow">{checksText(pull)}</span>{pull.failed.length > 0 && act('ci', t('pull.fixCi'))}</div>
          {pull.failed.length > 0 && (
            <ul>
              {pull.failed.map((c, i) => (
                <li key={i} className="pr-row">
                  <Icon name="x" size="sm" className="del" />
                  <span className="grow"><bdi>{c.name}</bdi></span>
                  {c.url && <IconButton small label={t('pull.openCheck', { name: c.name })} icon="ext" onClick={() => openUrl(c.url!)} />}
                </li>
              ))}
            </ul>
          )}
        </section>
        {(pull.remarks.length > 0 || pull.outside > 0) && (
          <section className="pr-sec">
            <div className="pr-h"><h5>{t('pull.review')}</h5><span className="grow">{t('pull.remarks', { count: pull.remarks.length })}</span>{pull.remarks.length > 0 && act('remarks', t('pull.fixRemarks'))}</div>
            <ul>
              {pull.remarks.map((r, i) => (
                <li key={i} className="pr-row pr-remark">
                  <Icon name="chat" size="sm" className="t3" />
                  <div className="grow">
                    <p className="pr-who"><bdi className="med">{r.author}</bdi>{r.path && <bdi className="mono" dir="ltr">{r.path}{r.line ? `:${r.line}` : ''}</bdi>}</p>
                    <p className="pr-said" dir="auto">{r.text}</p>
                  </div>
                </li>
              ))}
            </ul>
            {pull.outside > 0 && <p className="pr-note">{t('pull.outside', { count: pull.outside })}</p>}
          </section>
        )}
        {pull.conflicts && open && <p className="pr-note">{t('pull.conflictsText', { base: pull.base })}</p>}
        {behind && (
          <section className="pr-sec">
            <div className="pr-h">
              <h5>{t('pull.notThere')}</h5>
              <span className="grow">{[view.ahead > 0 && t('pull.nCommits', { count: view.ahead }), view.changed > 0 && t('pull.nChanged', { count: view.changed })].filter(Boolean).join(', ')}</span>
              {!remoteClient && <button type="button" className="btn btn-secondary btn-sm" onClick={() => show(session, 'compose')}><Icon name="up" size="sm" />{t('pull.push')}</button>}
            </div>
          </section>
        )}
        <div className="pr-foot">
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => openUrl(pull.url)}><Icon name="ext" size="sm" />{t('pull.onGitHub')}</button>
          <span className="grow" />
          {view.checked_at && <span className="xs t3">{fmtAgo(view.checked_at)}</span>}
          <button type="button" className="btn btn-ghost btn-icon btn-sm" aria-label={t('pull.refresh')} data-tip={t('pull.refresh')} disabled={!!busy} onClick={() => void refresh()}>{busy === 'look' ? <span className="spin" /> : <Icon name="refresh" size="sm" />}</button>
        </div>
      </div>
    </Modal>
  );
}

/** The card of the session's last turn that changed files, compared with the files now. */
async function lastEvidence(session: string): Promise<TaskEvidence | null> {
  await useApp.getState().refreshEvidence(session);
  const items = useApp.getState().sessions[session]?.items ?? [];
  return items.flatMap((it) => (it.type === 'turn' && it.evidence ? [it.evidence] : [])).at(-1) ?? null;
}

const pickedOf = (draft: PullRequestDraft) => new Set(draft.changes.filter((c) => c.picked).map((c) => c.path));

function PullCompose({ session, onClose }: { session: string; onClose: () => void }) {
  const [draft, setDraft] = useState<PullRequestDraft | null>(null);
  const [evidence, setEvidence] = useState<TaskEvidence | null>(null);
  const [picked, setPicked] = useState<Set<string>>(new Set());
  const [branch, setBranch] = useState('');
  const [base, setBase] = useState('');
  // Texts the user wrote; until then they follow what is picked.
  const [own, setOwn] = useState<Partial<PullRequestTexts>>({});
  const [asDraft, setAsDraft] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [cleaned, setCleaned] = useState(false);
  // Sent, but how it stands could not be read.
  const [unseen, setUnseen] = useState(false);

  const read = useCallback(async () => {
    const [card, answer] = await Promise.all([lastEvidence(session).catch(() => null), transport.request({ type: 'PreparePullRequest', session_id: session })]);
    return { card, next: answer.draft };
  }, [session]);
  // `keep`: after a failed try the project may be another (a branch, a commit): the state is
  // read again and what the user wrote stays.
  const take = useCallback(({ card, next }: Awaited<ReturnType<typeof read>>, keep = false) => {
    setEvidence(card);
    setDraft(next);
    setPicked((now) => (keep ? new Set(next.changes.filter((c) => now.has(c.path)).map((c) => c.path)) : pickedOf(next)));
    if (!keep || !next.new_branch) setBranch(next.branch);
    if (!keep) setBase(next.base);
  }, []);
  const start = () => {
    setError(null);
    read().then((got) => take(got), (e: unknown) => setError(errorText(e)));
  };
  useEffect(() => {
    let live = true;
    read().then((got) => { if (live) take(got); }, (e: unknown) => { if (live) setError(errorText(e)); });
    return () => { live = false; };
  }, [read, take]);

  const update = !!draft?.number;
  const texts: PullRequestTexts = useMemo(() => {
    const title = own.title ?? draft?.title ?? '';
    return { title, body: own.body ?? (draft && !draft.number ? pullBody(draft, [...picked], evidence) : ''), message: own.message ?? title };
  }, [own, draft, picked, evidence]);
  const write = (part: Partial<PullRequestTexts>) => setOwn((o) => ({ ...o, ...part }));

  const send = async () => {
    if (!draft) return;
    setBusy(true);
    setError(null);
    setCleaned(false);
    try {
      const files = draft.changes.filter((c) => picked.has(c.path)).map(({ path, stamp }) => ({ path, stamp }));
      const answer = await transport.request({
        type: 'SendPullRequest', session_id: session,
        send: { repo: draft.repo, from: draft.from, base, head: draft.head, branch: branch.trim(), files, texts, open: !update, draft: asDraft },
      });
      if (answer.cleaned) {
        setOwn(answer.cleaned);
        setCleaned(true);
      } else {
        if (answer.view) usePulls.getState().set(session, answer.view);
        if (answer.view?.pull) usePulls.getState().show(session, 'details');
        else setUnseen(true);
        return;
      }
    } catch (e) {
      setError(errorText(e));
      await read().then((got) => take(got, true)).catch(() => undefined);
    }
    setBusy(false);
  };

  const title = update ? t('pull.pushTo', { n: draft.number! }) : t('pull.new');
  if (unseen) {
    return (
      <Modal title={title} className="pr" onClose={onClose}>
        <div className="alert ok" role="status"><Icon name="check" /><p className="grow">{t('pull.unseen')}</p></div>
      </Modal>
    );
  }
  if (!draft || draft.block) {
    return (
      <Modal title={title} className="pr" onClose={onClose}>
        {draft?.block ? <Blocked block={draft.block} onRetry={start} />
          : error ? <div className="alert bad" role="alert"><Icon name="alert" /><div className="grow"><p className="pr-err">{error}</p><div className="acts"><button type="button" className="btn btn-secondary btn-sm" onClick={start}><Icon name="refresh" size="sm" />{t('pull.again')}</button></div></div></div>
            : <p className="row gap-1 t3"><span className="spin" />{t('pull.reading')}</p>}
      </Modal>
    );
  }
  const something = draft.commits.length > 0 || picked.size > 0 || update;
  const ready = something && !!branch.trim() && !!base.trim() && (update || !!texts.title.trim());
  const toggle = (path: string, on: boolean) => setPicked((now) => {
    const next = new Set(now);
    if (on) next.add(path);
    else next.delete(path);
    return next;
  });
  const total = draft.changes.length + draft.more_changes;
  return (
    <Modal
      title={title}
      className="pr pr-new"
      onClose={onClose}
      footer={
        <>
          {!update && (
            <label className="cp-check pr-draft">
              <input type="checkbox" className="cb-native" checked={asDraft} onChange={(e) => setAsDraft(e.target.checked)} />
              <span>{t('pull.asDraft')}</span>
            </label>
          )}
          <span className="grow" />
          <button type="button" className="btn btn-ghost" onClick={onClose}>{t('common.cancel')}</button>
          <button type="button" className="btn btn-primary" disabled={!ready || busy} onClick={() => void send()}>{busy && <span className="spin" />}{t(update ? 'pull.push' : 'pull.create')}</button>
        </>
      }
    >
      <div className="pr-stack">
        {error && <div className="alert bad" role="alert"><Icon name="alert" /><p className="grow pr-err">{error}</p></div>}
        {cleaned && <div className="alert warn" role="alert"><Icon name="shield" /><p className="grow">{t('pull.cleaned')}</p></div>}
        <p className="pr-meta">
          <Icon name={draft.public ? 'globe' : 'lock'} size="sm" />
          <bdi className="mono">{draft.repo}</bdi>
          <span>{t(draft.public ? 'pull.public' : 'pull.private')}</span>
          {draft.from !== draft.repo && <span>{t('pull.fromFork', { repo: draft.from })}</span>}
        </p>
        {!update && (
          <>
            <div className="pr-two">
              <label className="field">
                <span className="label">{t('pull.branch')}</span>
                <input className="input mono" dir="ltr" value={branch} readOnly={!draft.new_branch} spellCheck={false} onChange={(e) => setBranch(e.target.value)} />
              </label>
              <label className="field">
                <span className="label">{t('pull.base')}</span>
                <input className="input mono" dir="ltr" value={base} spellCheck={false} onChange={(e) => setBase(e.target.value)} />
              </label>
            </div>
            {draft.new_branch && <p className="hint">{t('pull.newBranch')}</p>}
            <label className="field">
              <span className="label">{t('pull.name')}</span>
              <input className="input" autoFocus dir="auto" value={texts.title} maxLength={250} onChange={(e) => write({ title: e.target.value })} />
            </label>
            <label className="field">
              <span className="label">{t('pull.body')}</span>
              <textarea className="input pr-body" dir="auto" rows={10} value={texts.body} onChange={(e) => write({ body: e.target.value })} />
              <span className="hint">{t(evidence ? 'pull.bodyHint' : 'pull.noCard')}</span>
            </label>
          </>
        )}
        {total > 0 && (
          <section className="pr-sec">
            <div className="pr-h"><h5>{t('pull.commit')}</h5><span className="grow num">{t('pull.picked', { n: picked.size, total })}</span></div>
            <ul className="pr-files">
              {draft.changes.map((c) => (
                <li key={c.path}>
                  <label className="pr-file">
                    <input type="checkbox" className="cb-native" checked={picked.has(c.path)} onChange={(e) => toggle(c.path, e.target.checked)} />
                    <span className="grow"><bdi className="mono">{c.path}</bdi></span>
                    {c.status !== 'modified' && <span className="xs t3">{t(c.status === 'added' ? 'evidence.fileAdded' : 'evidence.fileDeleted')}</span>}
                  </label>
                </li>
              ))}
            </ul>
            {draft.more_changes > 0 && <p className="pr-note">{t('evidence.moreFiles', { count: draft.more_changes })}</p>}
            {picked.size > 0 && (
              <label className="field">
                <span className="label">{t('pull.message')}</span>
                <input className="input" autoFocus={update} dir="auto" value={texts.message} onChange={(e) => write({ message: e.target.value })} />
              </label>
            )}
          </section>
        )}
        {!something && <p className="hint">{t('pull.nothing')}</p>}
      </div>
    </Modal>
  );
}
