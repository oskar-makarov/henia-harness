import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type KeyboardEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { t } from '../i18n';
import { cx, fmtDuration } from '../lib/format';

/**
 * Icons that point along the line and so are mirrored right to left. Others, such as play,
 * refresh, the terminal or an external link, mean the same in both directions and stay.
 */
const MIRRORED = new Set(['arrow', 'left', 'right', 'undo', 'panel-r']);

export function Icon({ name, size, className }: { name: string; size?: 'sm' | 'xs'; className?: string }) {
  return (
    <svg className={cx('i', size && `i-${size}`, MIRRORED.has(name) && 'i-dir', className)} aria-hidden="true">
      <use href={`#i-${name}`} />
    </svg>
  );
}

export const Mark = () => (
  <svg className="mk" aria-hidden="true">
    <use href="#mark" />
  </svg>
);

/** An icon-only button: the label is both the accessible name and the tooltip. */
export function IconButton(p: { label: string; icon: string; onClick?: () => void; small?: boolean; kind?: 'ghost' | 'secondary' | 'primary'; pressed?: boolean; disabled?: boolean }) {
  return (
    <button
      type="button"
      className={cx('btn', `btn-${p.kind ?? 'ghost'}`, 'btn-icon', p.small && 'btn-sm', p.pressed && 'is-selected')}
      aria-label={p.label}
      aria-pressed={p.pressed}
      data-tip={p.label}
      disabled={p.disabled}
      onClick={p.onClick}
    >
      <Icon name={p.icon} size={p.small ? 'sm' : undefined} />
    </button>
  );
}

export function CopyButton({ text, label = t('common.copy') }: { text: string; label?: string }) {
  const [done, setDone] = useState(false);
  useEffect(() => {
    if (!done) return;
    const t = setTimeout(() => setDone(false), 1200);
    return () => clearTimeout(t);
  }, [done]);
  return <IconButton small label={done ? t('common.copied') : label} icon={done ? 'check' : 'copy'} onClick={() => void navigator.clipboard.writeText(text).then(() => setDone(true))} />;
}

/** Ticking duration since a moment. Only this text node re-renders. */
export function Elapsed({ since }: { since: number }) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, []);
  return <span className="num">{fmtDuration(Math.max(0, Math.floor((now - since) / 1000) * 1000))}</span>;
}

/** The current time, refreshed every `every` ms: for countdowns. */
export function useNow(every = 1000) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = setInterval(() => setNow(Date.now()), every);
    return () => clearInterval(timer);
  }, [every]);
  return now;
}

// ---------- Menu ----------

/** Renders the trigger of a menu. Spread the props onto a button. */
export type MenuTrigger = (props: { onClick: () => void; 'aria-haspopup': 'menu'; 'aria-expanded': boolean }) => ReactNode;

interface MenuProps {
  trigger: MenuTrigger;
  children: (close: () => void) => ReactNode;
  side?: 'top' | 'bottom';
  wide?: boolean;
  /** Extra classes of the popover. */
  className?: string;
  /** What takes the focus on open; by default the selected item, else the first one. */
  focus?: string;
  /** Runs when the menu opens. */
  onOpen?: () => void;
}

/** A popover menu in a portal, so it is neither clipped by an island nor blurred twice. */
export function Menu({ trigger, children, side = 'bottom', wide, className, focus, onOpen }: MenuProps) {
  // 'refocus' is closed too, and hands the focus back to the trigger.
  const [state, setState] = useState<'closed' | 'open' | 'refocus'>('closed');
  const open = state === 'open';
  const setOpen = (o: boolean) => setState(o ? 'open' : 'closed');
  const anchor = useRef<HTMLSpanElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({});

  const close = () => setState('refocus');

  useEffect(() => {
    if (state === 'refocus') anchor.current?.querySelector('button')?.focus();
  }, [state]);

  useLayoutEffect(() => {
    if (!open || !anchor.current || !menu.current) return;
    const viewport = window.visualViewport;
    const position = () => {
      if (!anchor.current || !menu.current) return;
      const a = anchor.current.getBoundingClientRect();
      const m = menu.current.getBoundingClientRect();
      const x = viewport?.offsetLeft ?? 0, y = viewport?.offsetTop ?? 0;
      const width = viewport?.width ?? innerWidth, height = viewport?.height ?? innerHeight;
      const maxHeight = Math.max(0, height - 16);
      const menuHeight = Math.min(m.height, maxHeight);
      const start = document.documentElement.dir === 'rtl' ? a.right - m.width : a.left;
      const above = a.top - menuHeight - 4, below = a.bottom + 4;
      let top = side === 'top' ? above : below;
      if (side === 'bottom' && below + menuHeight > y + height - 8 && above >= y + 8) top = above;
      if (side === 'top' && above < y + 8 && below + menuHeight <= y + height - 8) top = below;
      setStyle({ left: Math.max(x + 8, Math.min(start, x + width - m.width - 8)), top: Math.max(y + 8, Math.min(top, y + height - menuHeight - 8)), maxHeight });
    };
    position();
    const first = (focus ? menu.current.querySelector<HTMLElement>(focus) : null) ?? menu.current.querySelector<HTMLElement>('.mi.is-sel') ?? menu.current.querySelector<HTMLElement>('.mi');
    first?.focus();
    window.addEventListener('resize', position);
    viewport?.addEventListener('resize', position);
    viewport?.addEventListener('scroll', position);
    // A menu that turns into a form (the composer's "+") is placed again at its new size.
    const grown = new ResizeObserver(position);
    grown.observe(menu.current);
    return () => {
      grown.disconnect();
      window.removeEventListener('resize', position);
      viewport?.removeEventListener('resize', position);
      viewport?.removeEventListener('scroll', position);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, side]);

  useEffect(() => {
    if (!open) return;
    const away = (e: PointerEvent) => {
      if (!menu.current?.contains(e.target as Node) && !anchor.current?.contains(e.target as Node)) setOpen(false);
    };
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [open]);

  const onKey = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.stopPropagation();
      close();
    } else if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      const items = [...menu.current!.querySelectorAll<HTMLElement>('.mi:not(.is-disabled)')];
      const i = items.indexOf(document.activeElement as HTMLElement);
      items[(i + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length]?.focus();
    } else if (e.key === 'Tab') {
      setOpen(false);
    }
  };

  return (
    <span className="pop" ref={anchor}>
      {trigger({
        onClick: () => {
          if (!open) onOpen?.();
          setOpen(!open);
        },
        'aria-haspopup': 'menu',
        'aria-expanded': open,
      })}
      {open &&
        createPortal(
          <div className={cx('menu nest pop-menu', side, wide && 'wide', className)} role="menu" ref={menu} style={style} onKeyDown={onKey}>
            {children(close)}
          </div>,
          document.body,
        )}
    </span>
  );
}

// ---------- Tooltips ----------

/** Reads a size token in pixels, so positioning code uses the same scale as CSS. */
const token = (name: string) => parseFloat(getComputedStyle(document.documentElement).getPropertyValue(name));

/** One tooltip for the whole app. Shows the data-tip of the hovered or focused icon button. */
export function Tooltips() {
  const [tip, setTip] = useState<{ text: string; rect: DOMRect } | null>(null);
  const [below, setBelow] = useState(false);
  const el = useRef<HTMLSpanElement>(null);
  const [style, setStyle] = useState<CSSProperties>({});

  useEffect(() => {
    let timer = 0;
    const target = (e: Event) => (e.target as Element).closest?.('[data-tip]');
    const show = (e: Event) => {
      const t = target(e);
      clearTimeout(timer);
      if (!t) return setTip(null);
      timer = window.setTimeout(() => setTip({ text: t.getAttribute('data-tip')!, rect: t.getBoundingClientRect() }), 400);
    };
    const hide = () => {
      clearTimeout(timer);
      setTip(null);
    };
    document.addEventListener('pointerover', show);
    document.addEventListener('focusin', show);
    document.addEventListener('focusout', hide);
    document.addEventListener('pointerdown', hide);
    document.addEventListener('keydown', hide);
    return () => {
      clearTimeout(timer);
      document.removeEventListener('pointerover', show);
      document.removeEventListener('focusin', show);
      document.removeEventListener('focusout', hide);
      document.removeEventListener('pointerdown', hide);
      document.removeEventListener('keydown', hide);
    };
  }, []);

  useLayoutEffect(() => {
    if (!tip || !el.current) return;
    const w = el.current.offsetWidth;
    const h = el.current.offsetHeight;
    const edge = token('--space-1');
    const gap = token('--space-2');
    const center = tip.rect.left + tip.rect.width / 2;
    const left = Math.max(edge, Math.min(center - w / 2, innerWidth - w - edge));
    const below = tip.rect.top - h - gap < 0;
    setStyle({ left, top: below ? tip.rect.bottom + gap : tip.rect.top - h - gap, '--tip-arrow': `${center - left}px` } as CSSProperties);
    setBelow(below);
  }, [tip]);

  if (!tip) return null;
  // A tip of several lines (the numbers of a turn) reads as a small card.
  const lines = tip.text.split('\n');
  return createPortal(
    <span className={cx('tip float', below && 'below', lines.length > 1 && 'rich')} role="tooltip" ref={el} style={style}>
      {lines.length > 1 ? lines.map((line, i) => <span key={i} className={i === 0 ? 'tip-h' : undefined}>{line}</span>) : tip.text}
    </span>,
    document.body,
  );
}

// ---------- Modal ----------

export function Modal({ title, onClose, children, footer, className }: { title: string; onClose: () => void; children: ReactNode; footer?: ReactNode; className?: string }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    (box.current?.querySelector<HTMLElement>('[data-autofocus]') ?? box.current?.querySelector<HTMLElement>('button'))?.focus();
    return () => before?.focus();
  }, []);
  return createPortal(
    <div className="scrim overlay" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div
        className={cx('modal nest', className)}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        ref={box}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            onClose();
          }
        }}
      >
        <div className="modal-h">
          <h4>{title}</h4>
          <IconButton small label={t('common.close')} icon="x" onClick={onClose} />
        </div>
        <div className="modal-b">{children}</div>
        {footer && <div className="modal-f">{footer}</div>}
      </div>
    </div>,
    document.body,
  );
}
