// The response style of one session, picked in its title menu or the palette.
import { useEffect, useState } from 'react';
import type { StylesView } from '@protocol/StylesView';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { Icon } from './ui';
import { styleName } from '../screens/Project';

/** `None` follows the default, `none` turns the style off. */
export const NO_STYLE = 'none';

export const loadStyles = () => transport.request({ type: 'GetStyles' }).then((r) => r.styles);

export async function setSessionStyle(id: string, style: string | null) {
  await transport.request({ type: 'SetSessionStyle', session_id: id, style }).catch(useApp.getState().fail);
}

/** Every choice a session has, in menu order. */
export function styleChoices(view: StylesView): { id: string | null; label: string }[] {
  const def = [...view.builtin, ...view.settings.custom].find((s) => s.id === view.settings.default);
  return [
    { id: null, label: t('styles.followDefault', { name: def ? styleName(def) : t('styles.none') }) },
    { id: NO_STYLE, label: t('styles.none') },
    ...[...view.builtin, ...view.settings.custom].map((s) => ({ id: s.id, label: styleName(s) })),
  ];
}

export function SessionStyles({ id, close }: { id: string; close: () => void }) {
  const current = useApp((s) => s.sessions[id]?.summary.style ?? null);
  const [view, setView] = useState<StylesView | null>(null);
  useEffect(() => {
    loadStyles().then(setView, () => undefined);
  }, []);
  if (!view) return null;
  return (
    <>
      <div className="mh caps">{t('styles.session')}</div>
      {styleChoices(view).map((c) => (
        <button
          key={c.id ?? 'default'}
          type="button"
          role="menuitemradio"
          aria-checked={current === c.id}
          className={cx('mi', current === c.id && 'is-sel')}
          onClick={() => {
            void setSessionStyle(id, c.id);
            close();
          }}
        >
          <Icon name="pencil" size="sm" /><span className="trunc">{c.label}</span>
          {current === c.id && <span className="end"><Icon name="check" size="sm" /></span>}
        </button>
      ))}
    </>
  );
}
