// What backs "done" at the end of a turn that changed files: one quiet button on the
// turn's line, and the card it opens. The core keeps the record and says whether the files
// changed since; the card only shows it.
import { useEffect, useState } from 'react';
import type { GateCheck } from '@protocol/GateCheck';
import type { GateRun } from '@protocol/GateRun';
import type { EvidenceCheck } from '@protocol/EvidenceCheck';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { fmtCost, fmtDuration, fmtMessageTime, t } from '../i18n';
import { checkText, countOf, engineText, evidenceMarkdown, gapText, gateDetails, headline, isCompared, KIND, stateText, type Tone } from '../lib/evidence';
import { cx } from '../lib/format';
import type { Shot } from '../lib/gallery';
import { useImage } from '../lib/files';
import { isOpen, usePulls } from '../lib/pull';
import { opinionText, shownOpinion } from '../lib/opinion';
import { useApp } from '../state/store';
import { remoteClient } from '../transport';
import { CheckBody, CheckRow } from './Quality';
import { SecondOpinion } from './SecondOpinion';
import { Icon } from './ui';
import { Viewer } from './Widgets';

const ICON: Record<Tone, { name: string; cls: string }> = {
  ok: { name: 'check', cls: 'add' },
  unsure: { name: 'check', cls: 't3' },
  part: { name: 'check', cls: 'warnc' },
  bad: { name: 'x', cls: 'del' },
  old: { name: 'clock', cls: 't3' },
  none: { name: 'minus', cls: 't3' },
};
/** Files shown before "more". */
const FILES = 6;

/** The button on the turn's line. */
export function EvidenceButton({ e, open, onToggle }: { e: TaskEvidence; open: boolean; onToggle: () => void }) {
  const session = useApp((s) => s.activeId);
  const refresh = useApp((s) => s.refreshEvidence);
  const known = isCompared(e);
  // The record says how it was when the turn ended: ask whether it still holds.
  useEffect(() => {
    if (session) void refresh(session);
  }, [session, e.id, known, refresh]);
  const { tone, text } = headline(e);
  const count = countOf(e);
  const opinion = shownOpinion(e);
  const reviewer = useApp((s) => opinion?.running ? s.summaries.find((x) => x.id === opinion.session_id) : undefined);
  return (
    <button type="button" className={cx('turn-ev', tone)} aria-expanded={open} data-feed-fold onClick={() => { if (!open && session) void refresh(session); onToggle(); }}>
      <Icon name={ICON[tone].name} size="xs" className={ICON[tone].cls} />
      <span>{text}</span>
      {count && <span className="num t3">{t('evidence.count', count)}</span>}
      {opinion && <span className="turn-op t3">· <bdi>{opinion.engine_label}</bdi>: {opinionText(opinion, reviewer).text}</span>}
      <Icon name={open ? 'down' : 'right'} size="xs" />
    </button>
  );
}

function CheckLine({ c, detail }: { c: EvidenceCheck; detail: GateCheck | null }) {
  const [open, setOpen] = useState(false);
  const icon = c.stale ? { name: 'clock', cls: 't3' } : c.result === 'failed' ? { name: 'x', cls: 'del' } : c.result === 'changed' ? { name: 'image', cls: 'warnc' } : { name: 'check', cls: 'add' };
  const row = (
    <>
      <Icon name={icon.name} size="sm" className={icon.cls} />
      <span className="ev-k">{t(KIND[c.kind])}</span>
      <span className="ev-n">
        {c.name && <bdi className="mono">{c.name}</bdi>}
        {c.cwd && <bdi className="mono t3">{c.cwd}</bdi>}
      </span>
      <span className={cx('ev-s', !c.stale && c.result === 'failed' && 'del')}>
        {checkText(c)}
        {c.runs > 1 && `, ${t('evidence.runs', { count: c.runs })}`}
        {c.duration_ms >= 1000 && <span className="num"> · {fmtDuration(c.duration_ms)}</span>}
      </span>
    </>
  );
  if (!detail) return <li className="ev-row">{row}</li>;
  return (
    <li>
      <button type="button" className="ev-row" aria-expanded={open} onClick={() => setOpen(!open)}>{row}<Icon name={open ? 'down' : 'right'} size="xs" /></button>
      {open && <CheckBody c={detail} />}
    </li>
  );
}

function Thumb({ shot, label, stale, onOpen }: { shot: Shot; label: string; stale: boolean; onOpen: () => void }) {
  const url = useImage(shot.path);
  return (
    <button type="button" className={cx('ev-shot', stale && 'stale')} aria-label={label} data-tip={label} onClick={onOpen}>
      {url ? <img src={url} alt="" draggable={false} /> : <Icon name="image" size="sm" />}
    </button>
  );
}

function CopyMarkdown({ e }: { e: TaskEvidence }) {
  const fail = useApp((s) => s.fail);
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const timer = setTimeout(() => setDone(false), 1200);
    return () => clearTimeout(timer);
  }, [done]);
  const copy = async () => {
    const st = useApp.getState();
    // What leaves says whether it still holds now. A phone's browser copies only at once
    // with the tap: there the card is as it was compared when it opened.
    if (st.activeId && !remoteClient) await st.refreshEvidence(st.activeId);
    const items = (st.activeId && useApp.getState().sessions[st.activeId]?.items) || [];
    const now = items.flatMap((it) => (it.type === 'turn' && it.evidence?.id === e.id ? [it.evidence] : []))[0];
    await navigator.clipboard.writeText(evidenceMarkdown(now ?? e));
    setDone(true);
  };
  return (
    <button type="button" className="btn btn-secondary btn-sm" onClick={() => void copy().catch(fail)}>
      <Icon name={done ? 'check' : 'copy'} size="sm" />{done ? t('common.copied') : t('evidence.copy')}
    </button>
  );
}

/** The way to a pull request with this card in it, or to the one the branch has. */
function PullButton() {
  const session = useApp((s) => s.activeId);
  const open = usePulls((s) => !!session && isOpen(s.views[session]?.pull));
  if (!session) return null;
  return (
    <button type="button" className="btn btn-ghost btn-sm" data-act="pull" onClick={() => usePulls.getState().show(session, open ? 'details' : 'compose')}>
      <Icon name="pull" size="sm" />{t(open ? 'pull.see' : 'pull.menu')}
    </button>
  );
}

/** The card. `gate`: the last checks before the turn ended, for the output of a red one. */
export function EvidenceCard({ e, gate }: { e: TaskEvidence; gate?: GateRun }) {
  const [all, setAll] = useState(false);
  const [viewing, setViewing] = useState<number | null>(null);
  const details = gateDetails(e, gate);
  const files = all ? e.files : e.files.slice(0, FILES);
  const hidden = e.files_total - files.length;
  const shots: Shot[] = e.shots.map((s) => ({ path: s.path, caption: t('tool.imageSize', { width: s.width, height: s.height }), width: s.width, height: s.height }));
  const known = isCompared(e);
  return (
    <section className="ev-card" aria-label={t('evidence.title')}>
      {e.request && <p className="ev-req"><bdi>{e.request}</bdi></p>}
      {(e.checks.length > 0 || details.rest.length > 0) && (
        <div className="ev-sec">
          <h4>{t('evidence.checks')}</h4>
          <ul>
            {e.checks.map((c, i) => <CheckLine key={i} c={c} detail={details.of[i]} />)}
            {details.rest.map((c, i) => <CheckRow key={`rest-${i}`} c={c} />)}
          </ul>
        </div>
      )}
      {e.gaps.length > 0 && (
        <div className="ev-sec">
          <h4>{t('evidence.unverified')}</h4>
          <ul>
            {e.gaps.map((g, i) => (
              <li key={i} className="ev-row">
                <Icon name="minus" size="sm" className="t3" />
                <span className="ev-n">{g.name && <bdi className="mono">{g.name}</bdi>}<span>{gapText(g)}</span></span>
              </li>
            ))}
          </ul>
        </div>
      )}
      <SecondOpinion e={e} />
      <div className="ev-sec">
        <h4>{t('evidence.files')}</h4>
        <ul>
          {files.map((f) => (
            <li key={f.path} className="ev-row">
              <Icon name={f.status === 'added' ? 'plus' : f.status === 'deleted' ? 'trash' : 'pencil'} size="sm" className="t3" />
              <span className="ev-n"><bdi className="mono">{f.path}</bdi></span>
              {f.added !== null && f.added !== undefined && (
                <span className="ev-lines num" dir="ltr"><span className="add">+{f.added}</span>{(f.removed ?? 0) > 0 && <span className="del"> -{f.removed}</span>}</span>
              )}
            </li>
          ))}
        </ul>
        {hidden > 0 && (e.files.length > files.length
          ? <button type="button" className="btn btn-ghost btn-sm ev-more" onClick={() => setAll(true)}>{t('evidence.moreFiles', { count: hidden })}</button>
          : <p className="ev-note">{t('evidence.moreFiles', { count: hidden })}</p>)}
      </div>
      {shots.length > 0 && (
        <div className="ev-sec">
          <h4>{t('evidence.shots')}</h4>
          <div className="ev-shots">
            {shots.map((s, i) => {
              const stale = e.shots[i].stale;
              const label = stale ? `${s.caption}, ${t('evidence.outdated')}` : s.caption;
              return <Thumb key={s.path} shot={s} label={label} stale={stale} onOpen={() => setViewing(i)} />;
            })}
          </div>
        </div>
      )}
      <div className="ev-foot">
        <p className="ev-note">
          <bdi>{engineText(e)}</bdi>
          {e.cost !== null && e.cost !== undefined && <span className="num">{fmtCost(e.cost)}</span>}
          <span>{stateText(e)}</span>
          <span>{fmtMessageTime(e.at)}</span>
        </p>
        {(e.changed_since || !known) && <p className="ev-note">{t(known ? 'evidence.changedSince' : 'evidence.unknownNow')}</p>}
        <div className="row gap-1">
          <CopyMarkdown e={e} />
          {!remoteClient && <PullButton />}
        </div>
      </div>
      {viewing !== null && <Viewer shots={shots} at={viewing} onClose={() => setViewing(null)} />}
    </section>
  );
}
