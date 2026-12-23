// One place for everything that waits for the user: a row at the top of the session list
// with the count, and the queue it opens. Requests and questions are the same cards as in
// the chat; what is risky to decide without the work in view leads to its session.
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type { SessionInfo } from '../protocol/types';
import { t, type Key } from '../i18n';
import { asks, attention, isResult, type AttentionItem, type AttentionKind } from '../lib/attention';
import { projectName } from '../lib/folder';
import { cx, fmtAgo } from '../lib/format';
import { openSpaceSession, useAttention } from '../state/attention';
import { useSpaces } from '../state/spaces';
import { useApp } from '../state/store';
import { Permission } from './blocks';
import { Question } from './Question';
import { Icon, Modal } from './ui';
import { isMac } from './WindowControls';

export const attentionShortcut = () => (isMac ? t('key.attention').replace('Ctrl', 'Cmd') : t('key.attention'));

const LOOK: Record<AttentionKind, { icon: string; cls: string; text: Key }> = {
  permission: { icon: 'shield', cls: 'warnc', text: 'status.approval' },
  question: { icon: 'chat', cls: 'warnc', text: 'status.question' },
  balance: { icon: 'wallet', cls: 'warnc', text: 'status.balance' },
  later: { icon: 'chat', cls: 't3', text: 'attention.later' },
  failed: { icon: 'x', cls: 'del', text: 'evidence.failed' },
  error: { icon: 'alert', cls: 'del', text: 'status.failed' },
  done: { icon: 'check', cls: 'add', text: 'status.done' },
};

/** What waits here and in the Office spaces of this window. */
export function useCounts(): { asking: number; results: number } {
  const looking = useAttention((s) => s.looking);
  const items = attention(useApp((s) => s.summaries)).filter((i) => asks(i) || i.sessionId !== looking);
  const spaces = Object.values(useAttention((s) => s.spaces)).flat();
  const results = items.filter(isResult).length + spaces.filter(isResult).length;
  return { asking: items.length + spaces.length - results, results };
}

export const countText = ({ asking, results }: { asking: number; results: number }) =>
  [asking > 0 && t('attention.asking', { count: asking }), results > 0 && t('attention.results', { count: results })].filter(Boolean).join(', ');

/** The row at the top of the session list. Nothing while nothing waits. */
export function AttentionEntry() {
  const counts = useCounts();
  const setOpen = useAttention((s) => s.setOpen);
  if (!counts.asking && !counts.results) return null;
  const label = `${t('sessions.group.needs')}: ${countText(counts)}`;
  return (
    <button type="button" className="attn-entry" aria-haspopup="dialog" aria-label={label} data-tip={`${label} (${attentionShortcut()})`} onClick={() => setOpen(true)}>
      <span className="caps trunc">{t('sessions.group.needs')}</span>
      {counts.asking > 0 && <span className="attn-n num">{counts.asking}</span>}
      {counts.results > 0 && <span className="attn-r num"><Icon name="check" size="xs" />{counts.results}</span>}
      <Icon name="right" size="xs" />
    </button>
  );
}

function Row({ kind, title, from, place, at, onOpen }: { kind: AttentionKind; title: string; from?: string | null; place: string; at: number; onOpen: () => void }) {
  const look = LOOK[kind];
  return (
    <button type="button" className="attn-row" onClick={onOpen}>
      <Icon name={look.icon} size="sm" className={look.cls} />
      <span className="attn-t">
        <span className="trunc"><bdi>{title}</bdi></span>
        <span className="t3 xs">
          <span>{t(look.text)}</span>
          {from && <bdi>{t('perm.from', { name: from })}</bdi>}
          {place && <bdi>{place}</bdi>}
          <span>{fmtAgo(at)}</span>
        </span>
      </span>
      <Icon name="right" size="xs" className="t3" />
    </button>
  );
}

/** One session's requests and questions, answered here as in its feed. */
function Asks({ item, asker, onOpen }: { item: AttentionItem; asker: SessionInfo; onOpen: () => void }) {
  const asking = useAttention((s) => s.asking[item.asker]);
  const layout = useAttention((s) => Object.values(s.asking).flatMap((a) => [...a.permissions.map((p) => p.item.id), ...a.questions.map((q) => q.id)]).join(' '));
  const read = useAttention((s) => s.read);
  useEffect(() => { void read(asker); }, [read, asker]);
  const again = () => {
    const now = useApp.getState().summaries.find((s) => s.id === item.asker);
    if (now) void read(now, true);
  };
  if (!asking) return <p className="attn-note"><span className="spin" /></p>;
  if (asking.partial || (!asking.permissions.length && !asking.questions.length)) {
    return <p className="attn-note"><button type="button" className="btn btn-secondary btn-sm" onClick={onOpen}>{t('attention.answerThere')}</button></p>;
  }
  return (
    <>
      {asking.permissions.map(({ item: request, args }) => <Permission key={request.id} item={{ ...request, owner: item.asker }} queue={{ args, layout, onOpen, onAnswered: again }} />)}
      {asking.questions.map((q) => <Question key={q.id} question={q} owner={item.asker} layout={layout} onAnswered={again} />)}
    </>
  );
}

/** A place in the list never gets lower while the queue is open: nothing below moves up under the pointer. */
function Slot({ settled, title, children }: { settled: boolean; title: string; children: ReactNode }) {
  const box = useRef<HTMLLIElement>(null);
  const [height, setHeight] = useState(0);
  useLayoutEffect(() => {
    if (settled || !box.current) return;
    const watch = new ResizeObserver(([entry]) => setHeight((h) => Math.max(h, entry.borderBoxSize[0].blockSize)));
    watch.observe(box.current);
    return () => watch.disconnect();
  }, [settled]);
  return (
    <li ref={box} className={cx('attn-item', settled && 'settled')} style={{ minHeight: height }}>
      {settled ? <><Icon name="check" size="sm" className="t3" /><span className="attn-t t3"><span className="trunc"><bdi>{title}</bdi></span><span className="xs">{t('attention.settled')}</span></span></> : children}
    </li>
  );
}

function Queue() {
  const summaries = useApp((s) => s.summaries);
  const spaces = useAttention((s) => s.spaces);
  const profiles = useSpaces((s) => s.profiles);
  const setOpen = useAttention((s) => s.setOpen);
  const list = useRef<HTMLDivElement>(null);
  const now = attention(summaries);
  // The order of the moment it opened: later ones come at the end, settled ones keep their place.
  const [kept, setKept] = useState<AttentionItem[]>(now);
  const fresh = now.filter((i) => !kept.some((k) => k.id === i.id));
  if (fresh.length) setKept([...kept, ...fresh]);
  const current = new Map(now.map((i) => [i.id, i]));

  // An answered card takes its button away: the keyboard stays in the queue, so that Enter
  // never reaches a request in the feed behind it.
  useEffect(() => {
    if (!document.activeElement || document.activeElement === document.body) list.current?.focus();
  });

  const close = () => setOpen(false);
  const go = (sessionId: string) => {
    close();
    if (useSpaces.getState().activeId) useSpaces.getState().select(null);
    void useApp.getState().open(sessionId);
  };
  const results = kept.filter((i) => isResult(i) && current.has(i.id));
  const elsewhere = profiles.filter((p) => spaces[p.id]?.length);
  const section = (title: string, items: AttentionItem[]) => items.length > 0 && (
    <section aria-label={title}>
      <h5 className="caps">{title}</h5>
      <ul>
        {items.map((i) => {
          const item = current.get(i.id);
          const asker = summaries.find((s) => s.id === i.asker);
          const open = () => go(i.sessionId);
          return (
            <Slot key={i.id} settled={!item} title={i.title}>
              <Row kind={i.kind} title={(item ?? i).title} from={i.from} place={projectName(i.project)} at={(item ?? i).at} onOpen={open} />
              {item && asker && asks(i) && i.kind !== 'balance' && <Asks item={item} asker={asker} onOpen={open} />}
            </Slot>
          );
        })}
      </ul>
    </section>
  );
  return (
    <Modal title={t('sessions.group.needs')} className="attn" onClose={close}>
      <div ref={list} className="attn-list" tabIndex={-1} data-autofocus>
        {!now.length && !elsewhere.length && <p className="attn-empty">{t('attention.empty')}</p>}
        {section(t('attention.answer'), kept.filter(asks))}
        {section(t('attention.look'), kept.filter(isResult))}
        {elsewhere.map((p) => (
          <section key={p.id} aria-label={p.name}>
            <h5 className="caps">{p.name}</h5>
            <ul>
              {spaces[p.id].map((i) => (
                <li key={`${i.kind}:${i.sessionId}`} className="attn-item">
                  <Row kind={i.kind} title={i.title} place={projectName(i.project)} at={i.at} onOpen={() => { close(); useSpaces.getState().select(p.id); openSpaceSession(p.id, i.sessionId); }} />
                </li>
              ))}
            </ul>
          </section>
        ))}
        {results.length > 1 && (
          <button type="button" className="btn btn-ghost btn-sm attn-all" onClick={() => results.forEach((i) => { const s = summaries.find((x) => x.id === i.sessionId); if (s) void useAttention.getState().seen(s); })}>
            <Icon name="check" size="sm" />{t('attention.allSeen')}
          </button>
        )}
      </div>
    </Modal>
  );
}

export function AttentionQueue() {
  const open = useAttention((s) => s.open);
  return open ? <Queue /> : null;
}
