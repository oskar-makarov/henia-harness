import { useEffect, useRef, useState, type RefObject } from 'react';
import type { FeedItem } from '../state/reducer';
import { t } from '../i18n';

type UserMessage = Extract<FeedItem, { type: 'user' }>;

/** A compact index of sent messages, shared by local and embedded workspace chats. */
export function MessageNav({ messages, scroller, onSelect }: { messages: UserMessage[]; scroller: RefObject<HTMLDivElement | null>; onSelect(): void }) {
  const nav = useRef<HTMLElement>(null);
  const [active, setActive] = useState(0);
  const [preview, setPreview] = useState<{ index: number; top: number } | null>(null);
  const ids = messages.map((message) => message.id).join('\0');
  useEffect(() => {
    const marker = nav.current?.querySelector<HTMLElement>('[aria-current]');
    const list = marker?.parentElement;
    if (!marker || !list) return;
    const item = marker.getBoundingClientRect(), box = list.getBoundingClientRect();
    if (item.top < box.top) list.scrollTop += item.top - box.top;
    else if (item.bottom > box.bottom) list.scrollTop += item.bottom - box.bottom;
  }, [active, ids]);
  useEffect(() => {
    const feed = scroller.current;
    if (!feed || !ids) return;
    let positions: number[] = [];
    let pending = 0;
    const update = () => {
      pending = 0;
      const position = feed.scrollTop + Math.min(80, feed.clientHeight / 4);
      let index = 0;
      for (let i = 0; i < positions.length; i++) { if (positions[i] <= position) index = i; else break; }
      if (feed.scrollHeight - feed.scrollTop - feed.clientHeight < 2) index = positions.length - 1;
      setActive(Math.max(0, index));
    };
    const scroll = () => { if (!pending) pending = requestAnimationFrame(update); };
    const measure = () => {
      const top = feed.getBoundingClientRect().top;
      positions = ids.split('\0').map((id) => {
        const element = feed.querySelector<HTMLElement>(`[data-mid="${CSS.escape(id)}"]`);
        return element ? element.getBoundingClientRect().top - top + feed.scrollTop : 0;
      });
      scroll();
    };
    const observer = new ResizeObserver(measure);
    if (feed.firstElementChild) observer.observe(feed.firstElementChild);
    observer.observe(feed);
    feed.addEventListener('scroll', scroll, { passive: true });
    measure();
    return () => { observer.disconnect(); feed.removeEventListener('scroll', scroll); cancelAnimationFrame(pending); };
  }, [ids, scroller]);
  if (messages.length < 2) return null;
  return <nav ref={nav} className="message-nav" aria-label={t('feed.messageNav')}>
    <div className="message-nav-list" onMouseLeave={() => setPreview(null)}>
      {messages.map((message, index) => <button type="button" key={message.id} aria-label={t('feed.goToMessage', { number: index + 1 }) + ': ' + message.text.slice(0, 160)} aria-current={active === index ? 'location' : undefined}
        onMouseEnter={(event) => setPreview({ index, top: event.currentTarget.getBoundingClientRect().top - nav.current!.getBoundingClientRect().top })}
        onFocus={(event) => setPreview({ index, top: event.currentTarget.getBoundingClientRect().top - nav.current!.getBoundingClientRect().top })}
        onBlur={() => setPreview(null)}
        onClick={() => {
          const feed = scroller.current;
          const target = feed?.querySelector<HTMLElement>(`[data-mid="${CSS.escape(message.id)}"]`);
          if (!feed || !target) return;
          onSelect();
          feed.scrollTop += target.getBoundingClientRect().top - feed.getBoundingClientRect().top - 16;
          setActive(index);
          setPreview(null);
        }} />)}
    </div>
    {preview && messages[preview.index] && <div className="message-nav-preview nest" style={{ top: preview.top }}><b className="xs">{t('feed.goToMessage', { number: preview.index + 1 })}</b><p>{messages[preview.index].text.replace(/\s+/g, ' ').trim().slice(0, 240)}</p></div>}
  </nav>;
}
