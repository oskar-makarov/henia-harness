import { useEffect, useRef } from 'react';
import { t } from '../i18n';
import { useApp } from '../state/store';
import { useCounts } from './Attention';
import { cx } from '../lib/format';
import { IconButton } from './ui';
import { isMac } from './WindowControls';

/** The shortcut that folds the session list, as the platform writes it. */
export const sidebarShortcut = () => (isMac ? t('key.sidebar').replace('Ctrl', 'Cmd') : t('key.sidebar'));

/** Folds the session list away or brings it back; stays in the title bar either way. */
export function SidebarToggle() {
  const off = useApp((s) => s.sidebarOff);
  const set = useApp((s) => s.setSidebarOff);
  const asking = useCounts().asking;
  const label = [`${t(off ? 'sidebar.show' : 'sidebar.hide')} (${sidebarShortcut()})`, off && asking > 0 && t('attention.asking', { count: asking })].filter(Boolean).join('. ');
  return (
    <span className={cx('sb-toggle', off && asking > 0 && 'asks')}>
      <IconButton small label={label} icon="panel-l" onClick={() => set(!off)} />
    </span>
  );
}

const MIN_SIDEBAR = 220;

/** The inner edge of the session list: drag it, or use the arrow keys, to change the width; a double click resets it. */
export function SidebarGrip() {
  const width = useApp((s) => s.sidebarWidth);
  const setWidth = useApp((s) => s.setSidebarWidth);
  const clamp = (w: number) => Math.round(Math.min(Math.max(w, MIN_SIDEBAR), Math.min(innerWidth * 0.5, 640)));
  const current = () => width ?? document.querySelector('.win-body>.side')?.getBoundingClientRect().width ?? MIN_SIDEBAR;
  const rtl = document.documentElement.dir === 'rtl';
  return (
    <div
      className="sb-grip"
      role="separator"
      aria-orientation="vertical"
      aria-label={t('sidebar.resize')}
      aria-valuenow={Math.round(current())}
      aria-valuemin={MIN_SIDEBAR}
      tabIndex={0}
      onDoubleClick={() => setWidth(null)}
      onKeyDown={(e) => {
        if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
          e.preventDefault();
          setWidth(clamp(current() + (e.key === (rtl ? 'ArrowLeft' : 'ArrowRight') ? 24 : -24)));
        }
        if (e.key === 'Home') setWidth(null);
      }}
      onPointerDown={(e) => {
        const grip = e.currentTarget;
        grip.setPointerCapture(e.pointerId);
        const side = grip.parentElement?.getBoundingClientRect();
        const move = (m: PointerEvent) => setWidth(clamp(rtl ? (side?.right ?? innerWidth) - m.clientX : m.clientX - (side?.left ?? 0)));
        const up = () => {
          grip.removeEventListener('pointermove', move);
          grip.removeEventListener('pointerup', up);
        };
        grip.addEventListener('pointermove', move);
        grip.addEventListener('pointerup', up);
      }}
    />
  );
}

/** How long the pointer rests at the edge before the list slides out, so a pass does not trigger it. */
const DWELL_MS = 90;
/** The pointer may stray this far from the list before it slides away again. */
const SLACK = 16;

/**
 * While the session list is folded away: a strip at the left edge of the window slides it
 * over the session as the pointer rests there, and it goes again when the pointer leaves it.
 */
export function SidebarEdge({ peek, setPeek }: { peek: boolean; setPeek(on: boolean): void }) {
  const timer = useRef(0);

  useEffect(() => () => window.clearTimeout(timer.current), []);

  // Another session picked: the list gets out of the way.
  useEffect(() => useApp.subscribe((s, before) => { if (s.activeId !== before.activeId) setPeek(false); }), [setPeek]);

  useEffect(() => {
    if (!peek) return;
    const side = document.querySelector<HTMLElement>('.win-body > .side');
    // A menu or dialog opened from the list keeps it where it is, as does a field being edited in it.
    const held = () => !!side?.matches(':focus-within') || !!document.querySelector('[role="menu"], [role="dialog"]');
    const move = (e: PointerEvent) => {
      const body = side?.offsetParent?.getBoundingClientRect();
      if (!side || !body || held()) return;
      const x = e.clientX - body.left;
      if (x < side.offsetLeft - SLACK || x > side.offsetLeft + side.offsetWidth + SLACK) setPeek(false);
    };
    const key = (e: KeyboardEvent) => { if (e.key === 'Escape' && !held()) setPeek(false); };
    const out = () => setPeek(false);
    document.addEventListener('pointermove', move);
    document.addEventListener('keydown', key);
    document.documentElement.addEventListener('mouseleave', out);
    return () => {
      document.removeEventListener('pointermove', move);
      document.removeEventListener('keydown', key);
      document.documentElement.removeEventListener('mouseleave', out);
    };
  }, [peek, setPeek]);

  if (peek) return null;
  return (
    <div
      className="side-edge"
      aria-hidden="true"
      onPointerEnter={(e) => {
        if (e.pointerType === 'touch') return;
        window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setPeek(true), DWELL_MS);
      }}
      onPointerLeave={() => window.clearTimeout(timer.current)}
    />
  );
}
