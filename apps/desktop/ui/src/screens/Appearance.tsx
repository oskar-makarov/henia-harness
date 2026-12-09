import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { remoteClient } from '../transport';
import { spaceClient } from '../lib/spaceClient';
import { isMac } from '../components/WindowControls';
import { Choice } from '../components/rows';
import { backgroundsFor, DEFAULT_BG, type Theme } from '../lib/backgrounds';
import { setBackground, useBackground } from '../lib/appearance';
import { percent, SCALES, setScale, useScale } from '../lib/scale';
import { cx } from '../lib/format';
import { Page } from './Settings';

/** How big everything is drawn, for this computer. The phone keeps its own size. */
function ScaleRow() {
  const scale = useScale((s) => s.scale);
  if (remoteClient) return null;
  return (
    <Choice<string>
      icon="search"
      cat="k-sky"
      label={t('general.scale')}
      note={t('general.scaleNote', { mod: isMac ? 'Cmd' : 'Ctrl' })}
      value={String(scale)}
      options={SCALES.map((v) => ({ id: String(v), label: percent(v) }))}
      onChange={(v) => setScale(Number(v))}
    />
  );
}

/** A small window in the palette of one preset: the tokens come from the preset itself, so it cannot drift from the real thing. */
function Tile({ theme, id, on }: { theme: Theme; id: string; on: boolean }) {
  const name = t(`appearance.bg.${id}` as Key);
  return (
    <button type="button" role="radio" aria-checked={on} aria-label={name} title={name} className={cx('bgt', on && 'on')} onClick={() => setBackground(theme, id)}>
      <span className="bgt-frame">
        <span className="bgt-view" aria-hidden="true" data-theme={theme} data-bg={id === DEFAULT_BG ? undefined : id}>
          <i className="bgt-side" />
          <i className="bgt-main">
            <b className="bgt-hi" />
            <b className="bgt-ln" />
            <b className="bgt-ln short" />
            <b className="bgt-field" />
          </i>
        </span>
      </span>
      <span className="bgt-name trunc">{name}</span>
    </button>
  );
}

/** The tiles of the backgrounds the open theme offers; a page in an Office frame has no background of its own. */
function BackgroundPicker() {
  const theme = useApp((s) => s.theme);
  const chosen = useBackground((s) => s[theme]);
  return (
    <>
      <div className="caps glist-h">{t('appearance.background')}</div>
      <div className="glist nest bg-grid" role="radiogroup" aria-label={t('appearance.background')}>
        {backgroundsFor(theme).map((id) => <Tile key={`${theme}-${id}`} theme={theme} id={id} on={id === chosen} />)}
      </div>
      <p className="xs t3 glist-note">{t('appearance.backgroundNote')}</p>
    </>
  );
}

/** Theme, text size and the background, which recolours the panels, borders and highlights with it. */
export function Appearance() {
  const theme = useApp((s) => s.theme);
  return (
    <Page title="appearance.title" note="appearance.note">
      <div className="caps glist-h first">{t('appearance.display')}</div>
      <div className="glist nest">
        <Choice<Theme>
          icon={theme === 'dark' ? 'moon' : 'sun'}
          cat="k-acc"
          label={t('setup.theme')}
          value={theme}
          options={[{ id: 'light', label: t('setup.light') }, { id: 'dark', label: t('setup.dark') }]}
          onChange={(v) => v !== theme && useApp.getState().toggleTheme()}
        />
        <ScaleRow />
      </div>
      {!spaceClient && <BackgroundPicker />}
    </Page>
  );
}
