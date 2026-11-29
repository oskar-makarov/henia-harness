// The command palette: Ctrl+K (Cmd+K on macOS) searches every command, session, project,
// skill and MCP tool. A command with a list opens it as a second page.
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { create } from 'zustand';
import { allCommands, GROUPS, rank, type AppCommand } from '../lib/commands';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { Icon } from './ui';

interface Page {
  title: string;
  load: () => AppCommand[] | Promise<AppCommand[]>;
}

interface PaletteState {
  open: boolean;
  /** Pages opened from commands with a list; the palette itself is the bottom one. */
  pages: Page[];
  show(page?: Page): void;
  hide(): void;
}

export const usePalette = create<PaletteState>((set) => ({
  open: false,
  pages: [],
  show: (page) => set({ open: true, pages: page ? [page] : [] }),
  hide: () => set({ open: false, pages: [] }),
}));

/** Opens a command's list in the palette, as /model does without a name. */
export const showChildren = (c: AppCommand) => c.children && usePalette.getState().show({ title: c.title(), load: c.children });

const GROUP_KEYS: Record<string, Key> = { actions: 'palette.group.actions', sessions: 'palette.group.sessions', projects: 'palette.group.projects', skills: 'palette.group.skills', mcp: 'palette.group.mcp' };
const groupTitle = (g: string) => (GROUP_KEYS[g] ? t(GROUP_KEYS[g]) : g);
const order = (g: string) => {
  const i = (GROUPS as readonly string[]).indexOf(g);
  return i < 0 ? GROUPS.length : i;
};

/** The title with the matched letters marked. */
function Marked({ text, hits }: { text: string; hits: number[] }): ReactNode {
  if (!hits.length) return text;
  const set = new Set(hits);
  const parts: ReactNode[] = [];
  let run = '';
  let on = false;
  const flush = (i: number) => {
    if (run) parts.push(on ? <mark key={i}>{run}</mark> : run);
    run = '';
  };
  [...text].forEach((ch, i) => {
    if (set.has(i) !== on) {
      flush(i);
      on = set.has(i);
    }
    run += ch;
  });
  flush(text.length);
  return parts;
}

/** How many results each group shows before the query narrows it. */
const PER_GROUP = 8;

function PaletteBox() {
  const { pages, hide } = usePalette();
  const page = pages[pages.length - 1];
  const [query, setQuery] = useState('');
  const [items, setItems] = useState<AppCommand[] | null>(null);
  const [index, setIndex] = useState(0);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const listId = useId();

  useEffect(() => {
    let live = true;
    void Promise.resolve(page ? page.load() : allCommands()).then(
      (l) => live && setItems(l),
      () => live && setItems([]),
    );
    input.current?.focus();
    return () => {
      live = false;
    };
  }, [page]);

  const shown = useMemo(() => {
    const ranked = rank(query, items ?? []);
    if (page) return ranked;
    // On the first page: grouped, each group capped while nothing is typed.
    const groups = new Map<string, typeof ranked>();
    for (const r of ranked) {
      const g = groups.get(r.command.group) ?? [];
      if (query.trim() || g.length < PER_GROUP) g.push(r);
      groups.set(r.command.group, g);
    }
    return [...groups.entries()].sort((a, b) => (query.trim() ? 0 : order(a[0]) - order(b[0]))).flatMap(([, g]) => g.map((r, i) => ({ ...r, head: i === 0 })));
  }, [query, items, page]);
  useLayoutEffect(() => {
    list.current?.querySelector(`[data-i="${index}"]`)?.scrollIntoView({ block: 'nearest' });
  }, [index]);

  const pick = (c: AppCommand) => {
    if (c.children) {
      usePalette.setState((s) => ({ pages: [...s.pages, { title: c.title(), load: c.children! }] }));
      return;
    }
    hide();
    void Promise.resolve(c.run?.('')).catch(useApp.getState().fail);
  };

  const back = () => {
    if (pages.length) usePalette.setState((s) => ({ pages: s.pages.slice(0, -1) }));
    else hide();
  };

  const optionId = (i: number) => `${listId}-o${i}`;

  return (
    <div className="scrim overlay pal-scrim" onPointerDown={(e) => e.target === e.currentTarget && hide()}>
      <div className="pal menu nest" role="dialog" aria-modal="true" aria-label={t('palette.title')}>
        <div className="pal-h">
          {page ? (
            <button type="button" className="chip pal-crumb" onClick={back} aria-label={t('palette.back')}>
              <Icon name="left" size="sm" />{page.title}
            </button>
          ) : (
            <Icon name="search" />
          )}
          <input
            ref={input}
            className="pal-in"
            role="combobox"
            aria-expanded="true"
            aria-controls={listId}
            aria-autocomplete="list"
            aria-activedescendant={shown.length ? optionId(index) : undefined}
            aria-label={t('palette.search')}
            placeholder={page ? t('palette.filter') : t('palette.placeholder')}
            value={query}
            onChange={(e) => {
              setQuery(e.target.value);
              setIndex(0);
            }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
                e.preventDefault();
                if (shown.length) setIndex((i) => (i + (e.key === 'ArrowDown' ? 1 : shown.length - 1)) % shown.length);
              } else if (e.key === 'Enter') {
                e.preventDefault();
                if (shown[index]) pick(shown[index].command);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                e.stopPropagation();
                back();
              } else if (e.key === 'Backspace' && !query && pages.length) {
                e.preventDefault();
                back();
              } else if (e.key === 'Tab') {
                e.preventDefault();
              }
            }}
          />
          <kbd>{t('key.esc')}</kbd>
        </div>
        <div className="pal-list scroll" id={listId} role="listbox" aria-label={page?.title ?? t('palette.results')} ref={list}>
          {items === null && <div className="mh xs t3" role="status">{t('palette.loading')}</div>}
          {items !== null && !shown.length && <div className="mh xs t3" role="status">{t('palette.nothing')}</div>}
          {shown.map(({ command: c, hits, ...rest }, i) => {
            const head = !page && 'head' in rest && rest.head;
            return (
              <div key={c.id} role="presentation">
                {head && <div className="mh caps" role="presentation">{groupTitle(c.group)}</div>}
                <div
                  id={optionId(i)}
                  data-i={i}
                  role="option"
                  aria-selected={i === index}
                  className={cx('mi', i === index && 'is-hover')}
                  onPointerMove={() => setIndex(i)}
                  onClick={() => pick(c)}
                >
                  <Icon name={c.icon ?? 'right'} size="sm" />
                  <span className="trunc"><Marked text={c.title()} hits={hits} /></span>
                  {c.slash && <span className="pal-slash mono">/{c.slash}</span>}
                  <span className="end">
                    {c.hint && <span className="trunc pal-hint">{c.hint()}</span>}
                    {c.children && <Icon name="right" size="sm" />}
                  </span>
                </div>
              </div>
            );
          })}
        </div>
        <div className="pal-f xs t3" aria-hidden="true">
          <span><kbd>↑</kbd><kbd>↓</kbd>{t('palette.move')}</span>
          <span><kbd>{t('key.enter')}</kbd>{t('palette.run')}</span>
          <span><kbd>{t('key.esc')}</kbd>{page ? t('palette.back') : t('common.close')}</span>
        </div>
      </div>
    </div>
  );
}

/** Mounted once; listens for Ctrl+K anywhere in the window. */
export function Palette() {
  const open = usePalette((s) => s.open);
  const pages = usePalette((s) => s.pages);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        const s = usePalette.getState();
        if (s.open) s.hide();
        else s.show();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);
  // Focus goes back where it was when the palette closes.
  const before = useRef<HTMLElement | null>(null);
  useEffect(() => {
    if (open) before.current = document.activeElement as HTMLElement | null;
    else before.current?.focus?.();
  }, [open]);
  if (!open) return null;
  return createPortal(<PaletteBox key={pages.length} />, document.body);
}
