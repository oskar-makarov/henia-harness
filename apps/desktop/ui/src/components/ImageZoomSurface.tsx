import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { wheelZoom } from '../lib/mediaZoom';

type Pose = { scale: number; x: number; y: number };
const INITIAL: Pose = { scale: 1, x: 0, y: 0 };
const clamp = (value: number, extent: number) => Math.max(-extent, Math.min(extent, value));

/** Image dimensions never contribute to the viewport's intrinsic size. */
export function ImageZoomSurface({ children, width, height }: { children: ReactNode; width: number; height: number }) {
  const viewport = useRef<HTMLDivElement>(null);
  const drag = useRef<{ id: number; x: number; y: number } | null>(null);
  const [box, setBox] = useState({ width: 0, height: 0 });
  const [natural, setNatural] = useState({ width, height });
  const [pose, setPose] = useState(INITIAL);
  const sourceWidth = natural.width || box.width || 1;
  const sourceHeight = natural.height || box.height || 1;
  const fit = Math.min(1, box.width / sourceWidth, box.height / sourceHeight);
  const fittedWidth = sourceWidth * fit, fittedHeight = sourceHeight * fit;
  const bounded = useCallback((p: Pose): Pose => ({ ...p,
    x: clamp(p.x, Math.max(0, (fittedWidth * p.scale - box.width) / 2)),
    y: clamp(p.y, Math.max(0, (fittedHeight * p.scale - box.height) / 2)),
  }), [box.width, box.height, fittedWidth, fittedHeight]);
  const shown = bounded(pose);
  useEffect(() => {
    const el = viewport.current!;
    const measure = () => setBox({ width: el.clientWidth, height: el.clientHeight });
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    measure();
    return () => observer.disconnect();
  }, []);
  useEffect(() => {
    const el = viewport.current!;
    const wheel = (event: WheelEvent) => {
      if (!event.ctrlKey || !Number.isFinite(event.deltaY)) return;
      event.preventDefault(); event.stopPropagation();
      const rect = el.getBoundingClientRect();
      const x = event.clientX - rect.left - box.width / 2;
      const y = event.clientY - rect.top - box.height / 2;
      setPose((previous) => {
        const p = bounded(previous), scale = wheelZoom(p.scale, event.deltaY, event.deltaMode);
        const ratio = scale / p.scale;
        return bounded({ scale, x: x - (x - p.x) * ratio, y: y - (y - p.y) * ratio });
      });
    };
    el.addEventListener('wheel', wheel, { passive: false });
    return () => el.removeEventListener('wheel', wheel);
  }, [box.width, box.height, bounded]);
  return <div ref={viewport} className="media-zoom viewer-zoom image-zoom" data-zoom={pose.scale}
    onLoadCapture={(event) => {
      if (event.target instanceof HTMLImageElement && event.target.naturalWidth) {
        setNatural({ width: event.target.naturalWidth, height: event.target.naturalHeight });
      }
    }}
    onDoubleClick={() => setPose(INITIAL)}
    onPointerDown={(event) => {
      if (event.button !== 0) return;
      event.preventDefault();
      drag.current = { id: event.pointerId, x: event.clientX, y: event.clientY };
      event.currentTarget.setPointerCapture(event.pointerId);
    }}
    onPointerMove={(event) => {
      const p = drag.current;
      if (!p || p.id !== event.pointerId) return;
      const dx = event.clientX - p.x, dy = event.clientY - p.y;
      drag.current = { id: p.id, x: event.clientX, y: event.clientY };
      setPose((previous) => { const p = bounded(previous); return bounded({ ...p, x: p.x + dx, y: p.y + dy }); });
    }}
    onPointerUp={() => { drag.current = null; }}
    onPointerCancel={() => { drag.current = null; }}
    onLostPointerCapture={() => { drag.current = null; }}>
    <div style={{ position: 'absolute', width: fittedWidth * pose.scale, height: fittedHeight * pose.scale,
      left: (box.width - fittedWidth * pose.scale) / 2 + shown.x,
      top: (box.height - fittedHeight * pose.scale) / 2 + shown.y }}>{children}</div>
  </div>;
}
