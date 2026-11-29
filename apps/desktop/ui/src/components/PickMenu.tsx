import { useMemo, useState, type ReactNode } from 'react';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { Icon, Menu, type MenuTrigger } from './ui';

/** One choice of a picker: one line, a short note at most. */
export interface PickItem {
  id: string;
  label: string;
  /** A short description, cut to the line. */
  note?: string | null;
  icon?: string;
  /** The id of the group it is listed under. */
  group?: string;
  selected?: boolean;
  disabled?: boolean;
  mono?: boolean;
  /** Small text at the end of the line, such as a context size. */
  end?: ReactNode;
}

export interface PickGroup {
  id: string;
  label: string;
  icon?: string;
}

interface Props {
  trigger: MenuTrigger;
  items: PickItem[];
  onPick: (item: PickItem) => void;
  /** With groups, the items open per group; a search looks through all of them. */
  groups?: PickGroup[];
  /** A caption above the list. */
  title?: string;
  side?: 'top' | 'bottom';
  /** Shown while the list is still loading. */
  loading?: boolean;
  /** Shown when there is nothing to choose. */
  empty?: string;
  /** Rows below the list, such as a link to the settings. */
  footer?: (close: () => void) => ReactNode;
  onOpen?: () => void;
}

/** The search shows once a list is longer than this. */
const SEARCH_FROM = 8;

const matches = (item: PickItem, words: string[]) => {
  const text = `${item.label} ${item.note ?? ''} ${item.id}`.toLowerCase();
  return words.every((w) => text.includes(w));
};

/**
 * A compact picker: a narrow list, one line per item, a search on top when the list is long,
 * groups that open in place, and the scroll inside. Every long dropdown uses it.
 */
export function PickMenu({ trigger, items, onPick, groups, title, side = 'top', loading, empty, footer, onOpen }: Props) {
  const [query, setQuery] = useState('');
  const [group, setGroup] = useState<string | null>(null);
  const searchable = items.length >= SEARCH_FROM;
  // A short list has room for a note under each name; a long one keeps one line per item.
  const stacked = !searchable;
  const grouped = !!groups && groups.length > 1;
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);

  const shown = useMemo(() => {
    if (words.length) return items.filter((i) => matches(i, words));
    if (grouped && group) return items.filter((i) => i.group === group);
    if (grouped) return items.filter((i) => !i.group || !groups!.some((g) => g.id === i.group));
    return items;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [items, query, group, grouped]);

  const groupLabel = (id?: string) => groups?.find((g) => g.id === id)?.label;
  const reset = () => {
    setQuery('');
    setGroup(null);
  };

  return (
    <Menu
      side={side}
      className="pick"
      focus={searchable ? '.pick-q' : undefined}
      onOpen={() => {
        reset();
        onOpen?.();
      }}
      trigger={trigger}
    >
      {(close) => {
        const pick = (item: PickItem) => {
          if (item.disabled) return;
          onPick(item);
          close();
        };
        return (
          <>
            {searchable && (
              <div className="pick-s">
                <Icon name="search" size="sm" />
                <input
                  className="pick-q"
                  value={query}
                  placeholder={t('pick.search')}
                  aria-label={t('pick.search')}
                  onChange={(e) => setQuery(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === 'Enter' && words.length && shown[0]) {
                      e.preventDefault();
                      pick(shown[0]);
                    }
                  }}
                />
              </div>
            )}
            {title && !group && !words.length && <div className="mh caps trunc">{title}</div>}
            <div className="pick-list scroll">
              {grouped && group && !words.length && (
                <button type="button" role="menuitem" className="mi pick-back" onClick={() => setGroup(null)}>
                  <Icon name="left" size="sm" />
                  <span className="trunc">{groupLabel(group)}</span>
                </button>
              )}
              {grouped &&
                !group &&
                !words.length &&
                groups!.map((g) => {
                  const count = items.filter((i) => i.group === g.id).length;
                  if (!count) return null;
                  const has = items.some((i) => i.group === g.id && i.selected);
                  return (
                    <button key={g.id} type="button" role="menuitem" aria-haspopup="menu" className={cx('mi', has && 'pick-has')} onClick={() => setGroup(g.id)}>
                      <Icon name={g.icon ?? 'layers'} size="sm" />
                      <span className="trunc">{g.label}</span>
                      <span className="end">
                        <span className="num">{count}</span>
                        <Icon name="right" size="xs" />
                      </span>
                    </button>
                  );
                })}
              {loading && <div className="mi is-disabled"><span className="spin" /></div>}
              {!loading && !shown.length && (!grouped || group || words.length > 0) && <div className="mi is-disabled pick-none">{words.length ? t('pick.none') : (empty ?? t('pick.none'))}</div>}
              {shown.map((item) => (
                <button
                  key={`${item.group ?? ''}:${item.id}`}
                  type="button"
                  role="menuitemradio"
                  aria-checked={!!item.selected}
                  className={cx('mi', stacked && item.note && 'two', item.selected && 'is-sel', item.disabled && 'is-disabled')}
                  onClick={() => pick(item)}
                >
                  {item.icon && <Icon name={item.icon} size="sm" />}
                  {stacked && item.note ? (
                    <span className="grow pick-t">
                      <span className={cx('pick-l trunc', item.mono && 'mono')}>{item.label}</span>
                      <small className="trunc">{item.note}</small>
                    </span>
                  ) : (
                    <>
                      <span className={cx('pick-l trunc', item.mono && 'mono')}>{item.label}</span>
                      {item.note && <span className="pick-n trunc">{item.note}</span>}
                    </>
                  )}
                  <span className="end">
                    {words.length > 0 && item.group && <span className="pick-g trunc">{groupLabel(item.group)}</span>}
                    {item.end}
                    {item.selected ? <Icon name="check" size="sm" /> : <span className="i i-sm" />}
                  </span>
                </button>
              ))}
            </div>
            {footer && (
              <>
                <hr />
                {footer(close)}
              </>
            )}
          </>
        );
      }}
    </Menu>
  );
}
