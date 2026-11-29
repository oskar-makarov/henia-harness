import { onCard } from '../lib/card';
import { memo, useCallback, useDeferredValue, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { ModelInfo } from '../protocol/types';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx, fmtNumber, fmtTokens } from '../lib/format';
import { price, ToolsBadge } from './Composer';
import { Icon } from './ui';

type Filter = 'tools' | 'vision' | 'reasoning';
const FILTERS: { id: Filter; label: Key; test: (m: ModelInfo) => boolean }[] = [
  { id: 'tools', label: 'models.filter.tools', test: (m) => m.supports_tools === true },
  { id: 'vision', label: 'models.filter.vision', test: (m) => m.supports_vision === true },
  { id: 'reasoning', label: 'models.filter.reasoning', test: (m) => m.supports_reasoning === true },
];

/** The list re-renders only when scrolling crosses a block of this many rows,
    and keeps one block rendered above and below the visible rows. */
const BLOCK = 12;

/** A model that was selected but the provider no longer lists. */
const gone = (id: string): ModelInfo => ({
  id, name: null, context_length: null, max_completion_tokens: null, supports_tools: null, supports_vision: null,
  supports_reasoning: null, input_usd: null, output_usd: null, uncensored: null,
});

const Row = memo(function Row(p: {
  m: ModelInfo;
  on: boolean;
  isDefault: boolean;
  isNew: boolean;
  isGone: boolean;
  toggle: (id: string) => void;
  choose: (id: string) => void;
}) {
  const { m } = p;
  const usable = m.supports_tools !== false && !p.isGone;
  return (
    <div className={cx('mrow clk', !p.on && 'off')} role="row" onClick={onCard(() => p.toggle(m.id))}>
      <button type="button" role="checkbox" aria-checked={p.on} aria-label={t('models.show', { model: m.id })} className={cx('cb', p.on && 'on')} onClick={() => p.toggle(m.id)}>
        <Icon name="check" />
      </button>
      <span className="mono trunc mname">{m.id}</span>
      <span className="tags">
        {p.isNew && <span className="badge sq wait">{t('models.new')}</span>}
        {p.isGone ? <span className="badge sq bad">{t('models.gone')}</span> : <ToolsBadge m={m} />}
        {m.supports_vision && <span className="badge sq">{t('model.vision')}</span>}
        {m.supports_reasoning && <span className="badge sq">{t('model.reasoning')}</span>}
      </span>
      <span className="num t2">{m.context_length ? fmtTokens(m.context_length) : ''}</span>
      <span className="num t2">{p.isGone ? '' : price(m)}</span>
      <button
        type="button"
        role="radio"
        aria-checked={p.isDefault}
        aria-label={t('models.useDefault', { model: m.id })}
        className={cx('cb radio', p.isDefault && 'on', !usable && 'is-disabled')}
        disabled={!usable}
        onClick={() => p.choose(m.id)}
      />
    </div>
  );
});

/**
 * Models of one provider: search, capability filters, the set shown in the picker,
 * and the default model. Used on the first run screen and in provider settings.
 */
export function ModelPicker({ providerId, loading, onCheck }: { providerId: string; loading: boolean; onCheck: () => void }) {
  const models = useApp((s) => s.models[providerId]);
  const shown = useApp((s) => s.shown[providerId]);
  const fresh = useApp((s) => s.fresh[providerId]);
  const def = useApp((s) => (s.defaultModel?.provider_id === providerId ? s.defaultModel.model : null));
  const { setShown, setDefaultModel } = useApp.getState();
  const [query, setQuery] = useState('');
  const [filters, setFilters] = useState<Filter[]>([]);
  const deferredQuery = useDeferredValue(query);

  const selected = useMemo(() => new Set(shown ?? []), [shown]);
  const newIds = useMemo(() => new Set(fresh ?? []), [fresh]);
  const listed = useMemo(() => new Set((models ?? []).map((m) => m.id)), [models]);
  // Selected models the provider dropped stay visible on top, so the choice is not lost silently.
  const all = useMemo(() => [...[...selected].filter((id) => models && !listed.has(id)).map(gone), ...(models ?? [])], [models, listed, selected]);
  const visible = useMemo(() => {
    const q = deferredQuery.trim().toLowerCase();
    const tests = FILTERS.filter((f) => filters.includes(f.id)).map((f) => f.test);
    return all.filter((m) => (!q || m.id.toLowerCase().includes(q)) && tests.every((t) => t(m)));
  }, [all, deferredQuery, filters]);

  const toggle = useCallback(
    (id: string) => {
      const now = new Set(useApp.getState().shown[providerId] ?? []);
      if (now.has(id)) now.delete(id);
      else now.add(id);
      setShown(providerId, [...now]);
    },
    [providerId, setShown],
  );
  const choose = useCallback(
    (id: string) => {
      setDefaultModel(providerId, id);
      const now = useApp.getState().shown[providerId] ?? [];
      if (!now.includes(id)) setShown(providerId, [...now, id]);
    },
    [providerId, setDefaultModel, setShown],
  );
  const bulk = (on: boolean) => {
    const ids = new Set(visible.map((m) => m.id));
    const next = on ? new Set([...selected, ...ids]) : new Set([...selected].filter((id) => !ids.has(id)));
    setShown(providerId, [...next]);
  };

  // Windowing: rows have one fixed height, only the visible slice is in the DOM.
  const hasList = models !== undefined;
  const box = useRef<HTMLDivElement>(null);
  const [view, setView] = useState({ block: 0, height: 0, row: 1 });
  const blockOf = (top: number, row: number) => Math.floor(top / row / BLOCK);
  useLayoutEffect(() => {
    const el = box.current;
    if (!el) return;
    const measure = () => {
      const row = parseFloat(getComputedStyle(el).getPropertyValue('--row')) || 1;
      setView({ block: blockOf(el.scrollTop, row), height: el.clientHeight, row });
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, [hasList]);
  const first = Math.max(0, (view.block - 1) * BLOCK);
  const last = Math.min(visible.length, (view.block + 2) * BLOCK + Math.ceil(view.height / view.row));

  const inFilter = visible.filter((m) => selected.has(m.id)).length;
  return (
    <div className="mpick">
      <div className="mpick-bar">
        <span className="in-wrap grow">
          <Icon name="search" size="sm" />
          <input className="input" placeholder={t('models.search')} aria-label={t('models.search')} value={query} onChange={(e) => setQuery(e.target.value)} />
        </span>
        <div className="seg" role="group" aria-label={t('models.filter')}>
          {FILTERS.map((f) => {
            const on = filters.includes(f.id);
            return (
              <button key={f.id} type="button" className={cx(on && 'on')} aria-pressed={on} onClick={() => setFilters(on ? filters.filter((x) => x !== f.id) : [...filters, f.id])}>
                {t(f.label)}
              </button>
            );
          })}
        </div>
        <button type="button" className={cx('btn btn-secondary', loading && 'is-loading')} onClick={onCheck}>
          {loading ? <span className="spin" /> : <Icon name="refresh" />}{t('models.check')}
        </button>
      </div>
      {!models ? (
        <div className="mpick-empty xs t3">{loading ? t('models.loading') : t('models.checkHint')}</div>
      ) : (
        <>
          <div className="mpick-sum">
            <span className="xs t2" role="status">
              <b className="num">{fmtNumber(selected.size)}</b> {t('models.ofSelected', { count: models.length })}
              {visible.length !== all.length && t('models.inFilter', { selected: inFilter, count: visible.length })}
              {newIds.size > 0 && t('models.newCount', { count: newIds.size })}
            </span>
            <span className="grow" />
            <button type="button" className="btn btn-ghost btn-sm" disabled={!visible.length} onClick={() => bulk(true)}>{t('models.selectAll')}</button>
            <button type="button" className="btn btn-ghost btn-sm" disabled={!inFilter} onClick={() => bulk(false)}>{t('models.deselectAll')}</button>
          </div>
          <div className="box nest mpick-list" role="table" aria-label={t('provider.models')} aria-rowcount={visible.length}>
            <div className="mrow head" role="row">
              <span />
              <span>{t('models.col.model')}</span>
              <span>{t('models.col.caps')}</span>
              <span>{t('models.col.context')}</span>
              <span>{t('models.col.price')}</span>
              <span>{t('models.col.default')}</span>
            </div>
            <div className="mpick-scroll scroll" ref={box} onScroll={(e) => {
                const block = blockOf(e.currentTarget.scrollTop, view.row);
                if (block !== view.block) setView((v) => ({ ...v, block }));
              }}>
              <div style={{ height: `calc(var(--row) * ${visible.length})` }} className="mpick-space">
                <div style={{ transform: `translateY(calc(var(--row) * ${first}))` }}>
                  {visible.slice(first, last).map((m) => (
                    <Row key={m.id} m={m} on={selected.has(m.id)} isDefault={def === m.id} isNew={newIds.has(m.id)} isGone={!listed.has(m.id)} toggle={toggle} choose={choose} />
                  ))}
                </div>
              </div>
              {!visible.length && <div className="mpick-empty xs t3">{t('models.noMatch')}</div>}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
