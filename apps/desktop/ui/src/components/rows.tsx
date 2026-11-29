// Rows of the grouped settings lists, shared by the settings screens and the first run.
import { onCard } from '../lib/card';
import { useEffect, useRef } from 'react';
import { useApp } from '../state/store';
import { cx } from '../lib/format';
import { Icon, Menu } from './ui';
import { isLanguage, language, LANGUAGE_CODES, LANGUAGE_NAMES, LANGUAGES, LOCALES, localeSetting, t, type LocaleSetting } from '../i18n';

/** A row of the grouped list with a menu of choices on the right. */
export function Choice<T extends string>(p: { icon: string; cat: string; label: string; note?: string; value: T; options: { id: T; label: string }[]; onChange: (v: T) => void }) {
  const current = p.options.find((o) => o.id === p.value) ?? p.options[0];
  return (
    <div className="gi">
      <span className={cx('tool-ic', p.cat)}><Icon name={p.icon} /></span>
      <span className="gi-t"><span className="trunc">{p.label}</span>{p.note && <small>{p.note}</small>}</span>
      <Menu
        trigger={(tp) => (
          <button type="button" className="pill-select" {...tp}>
            <span className="trunc">{current?.label}</span><Icon name="down" />
          </button>
        )}
      >
        {(close) =>
          p.options.map((o) => (
            <button
              key={o.id}
              type="button"
              role="menuitemradio"
              aria-checked={o.id === p.value}
              className={cx('mi', o.id === p.value && 'is-sel')}
              onClick={() => {
                p.onChange(o.id);
                close();
              }}
            >
              <span className="trunc">{o.label}</span>
              <span className="end">{o.id === p.value && <Icon name="check" size="sm" />}</span>
            </button>
          ))
        }
      </Menu>
    </div>
  );
}

/** The language list: each language in its own name, so it can be found whatever is shown now. */
export function languageOptions(withPseudo = false): { id: LocaleSetting; label: string }[] {
  return LOCALES.filter((l) => withPseudo || l !== 'pseudo').map((l) => ({
    id: l,
    label: l === 'system' ? t('general.language.system') : l === 'pseudo' ? t('general.language.pseudo') : LANGUAGE_NAMES[l],
  }));
}

/** A compact language menu for the first run, before any settings screen is reached. */
export function LanguageMenu() {
  const options = languageOptions();
  const value = localeSetting();
  const current = options.find((o) => o.id === value) ?? options[0];
  return (
    <Menu
      trigger={(tp) => (
        <button type="button" className="pill-select" aria-label={t('general.language')} {...tp}>
          <Icon name="globe" size="sm" />
          <span className="trunc">{current.label}</span>
          <Icon name="down" />
        </button>
      )}
    >
      {(close) =>
        options.map((o) => (
          <button
            key={o.id}
            type="button"
            role="menuitemradio"
            aria-checked={o.id === value}
            className={cx('mi', o.id === value && 'is-sel')}
            onClick={() => {
              close();
              if (o.id !== value) useApp.getState().setLanguage(o.id);
            }}
          >
            <span className="trunc" lang={isLanguage(o.id) ? o.id : undefined}>{o.label}</span>
            <span className="end">{o.id === value && <Icon name="check" size="sm" />}</span>
          </button>
        ))
      }
    </Menu>
  );
}

let refocusSwitch = false;

/**
 * The language switch of the title bar, on every screen: the code of the language shown now,
 * and a list of the languages in their own names. It sets the same setting as Settings does.
 */
export function LanguageSwitch() {
  const shown = language();
  const button = useRef<HTMLButtonElement>(null);
  // A new language draws the window again; the focus comes back to the switch it left.
  useEffect(() => {
    if (!refocusSwitch) return;
    refocusSwitch = false;
    button.current?.focus();
  }, []);
  return (
    <Menu
      trigger={(tp) => (
        <button ref={button} type="button" className="btn btn-ghost btn-sm lang-btn" aria-label={`${t('general.language')}: ${LANGUAGE_NAMES[shown]}`} data-tip={t('general.language')} {...tp}>
          <span lang={shown}>{LANGUAGE_CODES[shown]}</span>
        </button>
      )}
    >
      {(close) =>
        LANGUAGES.map((l) => (
          <button
            key={l}
            type="button"
            role="menuitemradio"
            aria-checked={l === shown}
            className={cx('mi', l === shown && 'is-sel')}
            onClick={() => {
              close();
              if (l === localeSetting()) return;
              refocusSwitch = true;
              useApp.getState().setLanguage(l);
            }}
          >
            <span className="trunc" lang={l}>{LANGUAGE_NAMES[l]}</span>
            <span className="end">{l === shown && <Icon name="check" size="sm" />}</span>
          </button>
        ))
      }
    </Menu>
  );
}

/** The models of every provider as `provider|model` choices, loading lists not loaded yet. */
export function useModelOptions() {
  const providers = useApp((s) => s.providers);
  const models = useApp((s) => s.models);
  const shown = useApp((s) => s.shown);
  useEffect(() => {
    for (const p of providers) if (!models[p.id]) useApp.getState().loadModels(p.id).catch(() => undefined);
  }, [providers, models]);
  return providers.flatMap((p) => (models[p.id] ?? []).filter((m) => !shown[p.id] || shown[p.id].includes(m.id)).map((m) => ({ id: `${p.id}|${m.id}`, label: `${p.name} · ${m.id}` })));
}

/** A row of the grouped list with a switch on the right. */
export function Toggle(p: { icon: string; cat: string; label: string; note?: string; on: boolean; onChange: (on: boolean) => void }) {
  return (
    <div className="gi clk" onClick={onCard(() => p.onChange(!p.on))}>
      <span className={cx('tool-ic', p.cat)}><Icon name={p.icon} /></span>
      <span className="gi-t"><span className="trunc">{p.label}</span>{p.note && <small>{p.note}</small>}</span>
      <button type="button" role="switch" aria-checked={p.on} aria-label={p.label} className={cx('sw-t', p.on && 'on')} onClick={() => p.onChange(!p.on)} />
    </div>
  );
}
