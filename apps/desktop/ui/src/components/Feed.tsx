import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { MemoryFeedLine } from './MemoryCard';
import { useActive, useApp } from '../state/store';
import { loadWorkspace, saveWorkspace } from '../lib/workspace';
import { t } from '../i18n';
import { FeedActions, FeedItemView } from './blocks';
import { useJump } from './History';
import { Icon } from './ui';
import { onFollowFeed } from '../lib/feedScroll';
import { groupFeed } from '../lib/feedGroups';
import { MessageNav } from './MessageNav';
import { Question } from './Question';
import { queuedChildReport } from '../lib/childReport';

/** How close to the bottom still counts as "following the stream". */
const STICK_PX = 48;

export function Feed() {
  const items = useActive((s) => s.items);
  const reports = (useActive((s) => s.queued) ?? []).filter((input) => queuedChildReport(input));
  const sessionId = useApp((s) => s.activeId);
  const paging = useApp(s => sessionId ? s.historyPaging[sessionId] : undefined);
  const anchor = useRef<{ session: string; id: string | null; top: number; height: number; scroll: number } | null>(null);
  const summary = useActive((s) => s.summary);
  const questions = useActive((s) => s.questions) ?? [];
  const scroller = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lastTop = useRef(0);
  const hidden = useRef(false);
  const touch = useRef<{ y: number; moved: boolean; followed: boolean; active: boolean } | null>(null);
  const settleTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const [away, setAway] = useState(false);
  const older = () => {
    const el = scroller.current;
    if (!el || !sessionId || !paging?.cursor || paging.loading || !el.clientHeight) return;
    const first = [...el.querySelectorAll<HTMLElement>('[data-mid]')].find(node => node.getBoundingClientRect().bottom >= el.getBoundingClientRect().top);
    anchor.current = { session: sessionId, id: first?.dataset.mid ?? null,
      top: first?.getBoundingClientRect().top ?? 0, height: el.scrollHeight, scroll: el.scrollTop };
    stick.current = false;
    void useApp.getState().loadOlder(sessionId);
  };
  useLayoutEffect(() => {
    const saved = anchor.current, el = scroller.current;
    if (!saved || saved.session !== sessionId || !el || !el.clientHeight || paging?.loading) return;
    const node = [...el.querySelectorAll<HTMLElement>('[data-mid]')].find(item => item.dataset.mid === saved.id);
    el.scrollTop = node ? el.scrollTop + node.getBoundingClientRect().top - saved.top : saved.scroll + el.scrollHeight - saved.height;
    lastTop.current = el.scrollTop;
    anchor.current = null;
  }, [paging?.version, paging?.loading, sessionId]);

  const measurable = useCallback(() => {
    const el = scroller.current!;
    if (!el.clientHeight) { hidden.current = true; return false; }
    if (hidden.current) {
      if (touch.current?.active) return false;
      hidden.current = false;
      if (!stick.current) el.scrollTop = lastTop.current;
    }
    return true;
  }, []);

  const toBottom = useCallback(() => {
    const el = scroller.current!;
    if (!stick.current || touch.current || !measurable()) return;
    const bottom = Math.max(0, el.scrollHeight - el.clientHeight);
    if (Math.abs(el.scrollTop - bottom) > 1) el.scrollTop = bottom;
    lastTop.current = el.scrollTop;
  }, [measurable]);

  const settleTouch = () => {
    if (settleTimer.current !== null) clearTimeout(settleTimer.current);
    const gesture = touch.current;
    if (!gesture || gesture.active) return;
    // Touchend precedes momentum scrolls. Wait for quiet before following again.
    settleTimer.current = setTimeout(() => {
      settleTimer.current = null;
      touch.current = null;
      const el = scroller.current!;
      const followed = gesture.followed && !gesture.moved;
      if (!measurable()) { stick.current = followed; return; }
      stick.current = followed || el.scrollHeight - el.scrollTop - el.clientHeight < 1;
      setAway(!stick.current);
      toBottom();
    }, 150);
  };

  const releaseTouch = () => {
    if (touch.current) touch.current.active = false;
    settleTouch();
  };

  useEffect(() => () => {
    if (settleTimer.current !== null) clearTimeout(settleTimer.current);
  }, []);

  const loaded = items !== undefined;
  const empty = items?.length === 0 && questions.length === 0 && reports.length === 0 && !paging?.livePending && !paging?.refs.length && !paging?.cursor;
  useJump(loaded && !empty);

  useEffect(() => onFollowFeed((id) => {
    if (id !== sessionId || !stick.current || touch.current) return;
    toBottom();
  }), [sessionId, toBottom]);

  // A session opens at its latest message, or where it was left when the workspace is restored.
  useLayoutEffect(() => {
    if (!loaded) return;
    const back = sessionId ? (loadWorkspace().scroll[sessionId] ?? 0) : 0;
    const el = scroller.current!;
    if (back > STICK_PX && el.scrollHeight - el.clientHeight > back) {
      el.scrollTop = el.scrollHeight - el.clientHeight - back;
      lastTop.current = el.scrollTop;
      stick.current = false;
      setAway(true);
    } else toBottom();
    // Only when the history arrives, not on every session change of the same feed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [loaded]);

  // Follow the stream while the user stays at the bottom. Any growth of the
  // content, a new item or a streamed token, goes through this one observer.
  useEffect(() => {
    if (!content.current) return;
    const ro = new ResizeObserver(() => {
      if (!measurable()) return;
      if (stick.current) toBottom();
    });
    ro.observe(content.current);
    if (scroller.current) ro.observe(scroller.current);
    return () => ro.disconnect();
  }, [loaded, empty, measurable, toBottom]);

  const onScroll = () => {
    const el = scroller.current!;
    if (!measurable()) return;
    if (el.scrollTop < 80 && paging?.cursor && !paging.loading && !paging.error) older();
    // A queued scroll event at the old bottom is not a manual scroll after growth.
    if (stick.current && !touch.current && el.scrollTop === lastTop.current) return;
    if (touch.current && el.scrollTop !== lastTop.current) touch.current.moved = true;
    const movedDown = el.scrollTop > lastTop.current;
    // Upward scrolling by wheel, keyboard or scrollbar pauses even near the bottom.
    if (el.scrollTop < lastTop.current) stick.current = false;
    lastTop.current = el.scrollTop;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < (stick.current ? STICK_PX : 1);
    stick.current = atBottom && !touch.current && (stick.current || movedDown);
    setAway(!stick.current);
    if (touch.current && !touch.current.active) settleTouch();
    if (sessionId) {
      const back = Math.round(el.scrollHeight - el.scrollTop - el.clientHeight);
      saveWorkspace((w) => {
        delete w.scroll[sessionId];
        if (!atBottom) w.scroll[sessionId] = back;
      });
    }
  };

  return (
    <>
      <div className="feed scroll" data-sid={sessionId ?? undefined} ref={scroller} onScroll={onScroll} onWheel={(e) => { if (e.deltaY < 0) stick.current = false; }}
        onClickCapture={(e) => {
          // Unfolding the last message must not carry the reader to its end.
          if (!(e.target as HTMLElement).closest('[data-feed-fold]')) return;
          stick.current = false;
          requestAnimationFrame(() => {
            const el = scroller.current;
            if (!el || !measurable()) return;
            stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < STICK_PX;
            setAway(!stick.current);
          });
        }}
        onTouchStart={(e) => { if (e.touches.length === 1) { if (settleTimer.current !== null) clearTimeout(settleTimer.current); touch.current = { y: e.touches[0].clientY, moved: false, followed: stick.current, active: true }; stick.current = false; } }}
        onTouchMove={(e) => { if (touch.current && e.touches.length && Math.abs(e.touches[0].clientY - touch.current.y) > 4) touch.current.moved = true; }}
        onTouchEnd={(e) => { if (!e.touches.length) releaseTouch(); }} onTouchCancel={releaseTouch} tabIndex={-1}>
        {paging && <div className="feed-in" aria-live="polite">
          {paging.loading && <div className="feed-history-loading" role="status"><span className="spin" aria-hidden="true" />{t('feed.historyLoading')}</div>}
          {paging.cursor && <p>{t('feed.historyPartial')}</p>}
          {paging.error && <p role="alert">{paging.updateRequired ? t('feed.historyUpdateRequired') : t('feed.historyError')}{' '}
            <button type="button" onClick={() => sessionId && (paging.cursor && !paging.refreshRequired ? older() : useApp.getState().retryHistory(sessionId))}>{t('feed.historyRetry')}</button></p>}
          {paging.cursor && !paging.loading && <button type="button" onClick={older}>{t('feed.historyOlder')}</button>}
          {paging.livePending && <p role="status">{t('feed.historyLivePending')}</p>}
          {paging.refs.map(ref => <button key={ref.id} type="button" disabled={paging.loading}
            onClick={() => sessionId && void useApp.getState().loadHistoryContent(sessionId, ref)}>{t('feed.historyContent', { bytes: ref.bytes })}</button>)}
        </div>}
        {!items ? (
          <div className="feed-in" aria-busy="true">
            <div className="skel w70" /><div className="skel w55" /><div className="skel w63" />
          </div>
        ) : empty ? (
          <div className="feed-empty">
            <div className="empty nest">
              <span className="ic"><Icon name="queue" /></span>
              <b>{t('feed.emptyTitle')}</b>
              <p>{t('feed.emptyText', { path: summary?.project_path ?? '' })}</p>
            </div>
          </div>
        ) : (
          <div className="feed-in" ref={content} role="log" aria-label={t('session.label')}>
            {groupFeed(items, reports).map((row) => row.type === 'actions' ? (
              <div className="fi" key={row.id}><FeedActions items={row.items} pending={row.pending} /></div>
            ) : (
              <div
                className="fi"
                key={row.item.id}
                data-mid={row.item.type === 'user' || row.item.type === 'assistant' ? row.item.id : undefined}
              >
                {row.item.type === 'history_placeholder'
                  ? <button type="button" disabled={paging?.loading} onClick={() => {
                    if (sessionId && row.item.type === 'history_placeholder') void useApp.getState().loadHistoryContent(sessionId, row.item.ref);
                  }}>{t('feed.historyContent', { bytes: row.item.ref.bytes })}</button>
                  : <FeedItemView item={row.item} />}
              </div>
            ))}
            {/* Open questions stay at the end, however far the work has gone since. */}
            {questions.map((question) => <div className="fi" key={question.id}><Question question={question} /></div>)}
            <MemoryFeedLine />
          </div>
        )}
      </div>
      {away && (
        <button
          type="button"
          className="rbtn jump"
          aria-label={t('feed.jump')}
          data-tip={t('feed.jump')}
          onClick={() => {
            if (touch.current?.active) return;
            if (settleTimer.current !== null) clearTimeout(settleTimer.current);
            touch.current = null;
            stick.current = true;
            setAway(false);
            toBottom();
          }}
        >
          <Icon name="down-to" />
        </button>
      )}
      {items && <MessageNav messages={items.filter((item) => item.type === 'user')} scroller={scroller} onSelect={() => {
        if (settleTimer.current !== null) clearTimeout(settleTimer.current);
        touch.current = null;
        stick.current = false;
        setAway(true);
      }} />}
    </>
  );
}
