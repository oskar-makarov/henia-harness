import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { wheelZoom } from '../lib/mediaZoom';

/** Native wheel handling prevents browser zoom only inside this viewer. */
export function ZoomSurface({ children, className = '' }: { children: ReactNode; className?: string }) {
  const viewport = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  const [scale, setScale] = useState(1);
  const current = useRef(1);
  const anchor = useRef<{ x: number; y: number; left: number; top: number; ratio: number } | null>(null);
  useEffect(() => {
    const el = viewport.current;
    if (!el) return;
    const measure = () => {
      const style = getComputedStyle(el);
      setWidth(el.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight));
    };
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    measure();
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !Number.isFinite(event.deltaY)) return;
      event.preventDefault();
      event.stopPropagation();
      const next = wheelZoom(current.current, event.deltaY, event.deltaMode);
      const box = el.getBoundingClientRect();
      anchor.current = { x: event.clientX - box.left, y: event.clientY - box.top, left: el.scrollLeft, top: el.scrollTop, ratio: next / current.current };
      current.current = next;
      setScale(next);
    };
    el.addEventListener('wheel', wheel, { passive: false });
    return () => { observer.disconnect(); el.removeEventListener('wheel', wheel); };
  }, []);
  useLayoutEffect(() => {
    const el = viewport.current, point = anchor.current;
    if (!el || !point) return;
    el.scrollLeft = (point.left + point.x) * point.ratio - point.x;
    el.scrollTop = (point.top + point.y) * point.ratio - point.y;
    anchor.current = null;
  }, [scale]);
  return <div ref={viewport} className={`media-zoom ${className}`} data-zoom={scale}>
    <div className="media-zoom-content" style={{ width: width || '100%', zoom: scale }}>{children}</div>
  </div>;
}
