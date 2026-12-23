// The part of the evidence card where another engine reviews the change: what it said, and
// one button to ask. Nothing here starts on its own.
import { useEffect, useRef, useState } from 'react';
import type { EngineTarget } from '@protocol/EngineTarget';
import type { Review } from '@protocol/Review';
import type { RunTarget } from '@protocol/RunTarget';
import type { TaskEvidence } from '@protocol/TaskEvidence';
import { fmtClock, fmtMessageTime, t } from '../i18n';
import { coreText } from '../i18n/core';
import { authorMessage, findings, opinionText, outdated, priceText, reviewers, type OpinionTone } from '../lib/opinion';
import { isSignInError, startSignIn } from '../lib/signin';
import { useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { PickMenu } from './PickMenu';
import { Icon } from './ui';

const ICON: Record<Exclude<OpinionTone, 'work'>, { name: string; cls: string }> = {
  wait: { name: 'hourglass', cls: 'warnc' },
  bad: { name: 'alert', cls: 'del' },
  ok: { name: 'eye', cls: 'add' },
  part: { name: 'eye', cls: 'warnc' },
  none: { name: 'eye', cls: 't3' },
};

function OpinionRow({ r, target }: { r: Review; target?: RunTarget }) {
  const child = useApp((s) => s.summaries.find((x) => x.id === r.session_id));
  const live = useApp((s) => !!s.historyPaging[s.activeId ?? '']?.livePending);
  const { send, open, fail } = useApp.getState();
  const [sent, setSent] = useState<'no' | 'busy' | 'yes'>('no');
  const { tone, text } = opinionText(r, child);
  const list = r.running ? [] : findings(r);
  const agent = target?.kind === 'agent' ? target.agent_id : null;
  const giveBack = async () => {
    setSent('busy');
    setSent((await send(authorMessage(r))) ? 'yes' : 'no');
  };
  return (
    <li className="op">
      <div className="ev-row">
        {tone === 'work' ? <span className="spin" /> : <Icon name={ICON[tone].name} size="sm" className={ICON[tone].cls} />}
        <span className="ev-n">
          <bdi>{r.engine_label}</bdi>
          <span>{text}</span>
        </span>
        {!r.running && (
          <span className="ev-s">
            {outdated(r) && `${t(r.changed_during ? 'opinion.changedDuring' : 'opinion.outdated')} · `}
            {!r.error && <bdi className="num">{priceText(r)}</bdi>}
            {r.at && <>{!r.error && ' · '}<bdi>{fmtMessageTime(r.at)}</bdi></>}
          </span>
        )}
      </div>
      {!r.running && r.error && r.error !== 'Stopped.' && <p className="op-text"><bdi>{coreText(r.error)}</bdi></p>}
      {!r.running && r.summary && <p className="op-text"><bdi>{r.summary}</bdi></p>}
      {list.length > 0 && (
        <ul className="op-list">
          {list.map((f, i) => (
            <li key={i}>
              {f.path && <bdi className="mono t3">{f.path}{f.line ? `:${f.line}` : ''}</bdi>}
              <bdi>{f.text}</bdi>
            </li>
          ))}
        </ul>
      )}
      <div className="op-acts">
        {!r.running && !r.error && (list.length > 0 || r.verdict === 'changes') && (
          <button type="button" className="btn btn-secondary btn-sm" disabled={sent !== 'no' || live} onClick={() => void giveBack()}>
            <Icon name={sent === 'yes' ? 'check' : 'undo'} size="sm" />{t(sent === 'yes' ? 'opinion.sent' : 'opinion.send')}
          </button>
        )}
        {agent && r.error && isSignInError(r.error) && !remoteClient && (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => void startSignIn({ id: agent, name: r.engine_label })}><Icon name="key" size="sm" />{t('signin.button', { name: r.engine_label })}</button>
        )}
        {r.running && (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => void transport.request({ type: 'Stop', session_id: r.session_id }).catch(fail)}><Icon name="stop" size="sm" />{t('opinion.stop')}</button>
        )}
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => void open(r.session_id)}>{t('opinion.open')}</button>
      </div>
    </li>
  );
}

export function SecondOpinion({ e }: { e: TaskEvidence }) {
  const id = e.session_id;
  const def = useApp((s) => s.defaultModel);
  const providers = useApp((s) => s.providers);
  const { fail, refreshEvidence, setView } = useApp.getState();
  const [targets, setTargets] = useState<EngineTarget[] | null>(null);
  const [starting, setStarting] = useState(false);
  const busy = useRef(false);
  const count = e.reviews?.length ?? 0;
  useEffect(() => {
    let gone = false;
    transport.request({ type: 'ListEngineTargets', session_id: id, evidence_id: e.id }).then((r) => { if (!gone) setTargets(r.targets); }, () => undefined);
    return () => { gone = true; };
    // A finished review may have used up the limit of its engine.
  }, [id, e.id, count]);

  const { known, rows } = reviewers(targets ?? [], e, def);
  const first = rows.find((r) => r.first);
  const running = e.reviews?.some((r) => r.running);
  const name = (r: (typeof rows)[number]) => (r.provider ? providers.find((p) => p.id === r.provider)?.name ?? r.label : r.label);
  const ask = async (target?: RunTarget) => {
    if (busy.current) return;
    busy.current = true;
    setStarting(true);
    try {
      await transport.request({ type: 'ReviewAction', session_id: id, action: 'second_opinion', args: { evidence_id: e.id, ...(target && { target }) } });
      await refreshEvidence(id, true);
    } catch (error) {
      fail(coreText(error instanceof Error ? error.message : String(error)));
    } finally {
      busy.current = false;
      setStarting(false);
    }
  };
  const canAsk = targets !== null && known && !running;
  if (!count && !canAsk) return null;
  return (
    <div className="ev-sec">
      <h4>{t('opinion.title')}</h4>
      {count > 0 && <ul>{e.reviews!.map((r) => <OpinionRow key={r.session_id} r={r} target={rows.find((x) => x.target.kind === 'agent' && x.label === r.engine_label)?.target} />)}</ul>}
      {canAsk && !first && (
        <div className="op-none">
          <p className="ev-note">{t(remoteClient ? 'opinion.nobodyPhone' : 'opinion.nobody')}</p>
          {!remoteClient && <button type="button" className="btn btn-secondary btn-sm" onClick={() => setView('engines')}>{t('error.openEngines')}</button>}
        </div>
      )}
      {canAsk && first && (
        <div className="op-ask">
          <button type="button" className="btn btn-secondary btn-sm op-go" disabled={starting} onClick={() => void ask(targets.some((x) => x.reviewer && x.target === first.target) ? undefined : first.target)}>
            {starting ? <span className="spin" /> : <Icon name="eye" size="sm" />}<span className="trunc">{t(count ? 'opinion.askAgain' : 'opinion.ask', { engine: first.label })}</span>
          </button>
          {rows.length > 1 && (
            <PickMenu
              side="bottom"
              title={t('opinion.pick')}
              items={rows.map((r) => ({
                id: r.key,
                label: name(r),
                icon: r.provider ? 'cpu' : 'term',
                selected: r.first,
                note: r.author ? t('opinion.author') : r.provider ? r.label : null,
                end: r.limited !== null ? <span className="xs">{t('pause.limitedUntil', { clock: fmtClock(r.limited) })}</span> : null,
              }))}
              onPick={(item) => { const row = rows.find((r) => r.key === item.id); if (row) void ask(row.target); }}
              trigger={(p) => <button type="button" className="btn btn-secondary btn-sm btn-icon" aria-label={t('opinion.pick')} data-tip={t('opinion.pick')} disabled={starting} {...p}><Icon name="down" size="sm" /></button>}
            />
          )}
          <span className="ev-note">{t('opinion.note')}</span>
        </div>
      )}
    </div>
  );
}
