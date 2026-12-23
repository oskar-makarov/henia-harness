import { useLayoutEffect, useRef, useState } from 'react';
import { t } from '../i18n';
import { cx } from '../lib/format';

/** A message longer than FOLD_OVER lines folds; the stylesheet shows 6 of them, so a fold always hides a few. */
const FOLD_OVER = 8;

/** The first guess, before the text is measured, so a long feed does not jump when it opens. */
export const looksLong = (text: string) => text.split('\n').reduce((lines, line) => lines + Math.max(1, Math.ceil(line.length / 75)), 0) > FOLD_OVER;

/** The text of a user's message: a long one is folded to a few lines until asked for. */
export function UserText({ text }: { text: string }) {
  const [long, setLong] = useState(() => looksLong(text));
  const [open, setOpen] = useState(false);
  const body = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const el = body.current!;
    const measure = () => {
      // A hidden feed has no size; what was measured before stays.
      if (el.clientWidth) setLong(el.scrollHeight > parseFloat(getComputedStyle(el).lineHeight) * FOLD_OVER + 2);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [text]);
  const toggle = () => {
    setOpen(!open);
    // Folding a message read to its end would leave the reader somewhere below it.
    if (open) requestAnimationFrame(() => {
      const bubble = body.current?.parentElement;
      const feed = bubble?.closest('.feed');
      if (bubble && feed && bubble.getBoundingClientRect().top < feed.getBoundingClientRect().top) bubble.scrollIntoView({ block: 'start' });
    });
  };
  return (
    <>
      <div ref={body} className={cx('msg-u-text', long && !open && 'folded')}>{text}</div>
      {long && <button type="button" className="msg-fold" data-feed-fold aria-expanded={open} onClick={toggle}>{t(open ? 'msg.showLess' : 'msg.showAll')}</button>}
    </>
  );
}
