import { useState } from 'react';
import { useApp } from '../state/store';
import { useSpaces } from '../state/spaces';
import { t, type Key } from '../i18n';
import { remoteClient } from '../transport';
import { spaceClient } from '../lib/spaceClient';
import { isMac } from '../components/WindowControls';
import { Choice, Toggle } from '../components/rows';
import { backgroundsFor, bubblesFor, DEFAULT_BG, DEFAULT_BUBBLE, type Theme } from '../lib/backgrounds';
import { effectiveScope, lookOf, saveTheme, setBackground, setBubble, setSync, useAppearance, useBackground, useBubble } from '../lib/appearance';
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
function Tile({ theme, id, on, scope }: { theme: Theme; id: string; on: boolean; scope: string | null }) {
  const name = t(`appearance.bg.${id}` as Key);
  return (
    <button type="button" role="radio" aria-checked={on} aria-label={name} title={name} className={cx('bgt', on && 'on')} onClick={() => setBackground(theme, id, scope)}>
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

/** The tiles of the backgrounds the open theme offers, for the space being set. */
function BackgroundPicker({ scope, theme, chosen }: { scope: string | null; theme: Theme; chosen: string }) {
  return (
    <>
      <div className="caps glist-h">{t('appearance.background')}</div>
      <div className="glist nest bg-grid" role="radiogroup" aria-label={t('appearance.background')}>
        {backgroundsFor(theme).map((id) => <Tile key={`${theme}-${id}`} theme={theme} id={id} on={id === chosen} scope={scope} />)}
      </div>
      <p className="xs t3 glist-note">{t('appearance.backgroundNote')}</p>
    </>
  );
}

/** The colour of the user's own messages: each choice is drawn as a message on the panel of the chosen background. */
function BubblePicker({ scope, theme, background, chosen }: { scope: string | null; theme: Theme; background: string; chosen: string }) {
  const offered = bubblesFor(theme, background);
  // A hue this background already wears is painted as its own colour.
  const current = offered.includes(chosen) ? chosen : DEFAULT_BUBBLE;
  return (
    <>
      <div className="caps glist-h">{t('appearance.bubble')}</div>
      <div className="glist nest bg-grid msg-grid" role="radiogroup" aria-label={t('appearance.bubble')}>
        {offered.map((id) => {
          const name = t(`appearance.bubble.${id}` as Key);
          return (
            <button key={id} type="button" role="radio" aria-checked={id === current} aria-label={name} title={name} className={cx('bgt', id === current && 'on')} onClick={() => setBubble(theme, id, scope)}>
              <span className="bgt-frame">
                <span className="bgt-msg" aria-hidden="true" data-theme={theme} data-bg={background === DEFAULT_BG ? undefined : background} data-msg={id === DEFAULT_BUBBLE ? undefined : id}>
                  <i><b className="bgt-ln" /><b className="bgt-ln short" /></i>
                </span>
              </span>
              <span className="bgt-name trunc">{name}</span>
            </button>
          );
        })}
      </div>
      <p className="xs t3 glist-note">{t('appearance.bubbleNote')}</p>
    </>
  );
}

/** One look for every space, or a look for each: then the space being set is picked here. */
function SpacesRows({ scope, pick }: { scope: string | null; pick: (id: string | null) => void }) {
  const profiles = useSpaces((s) => s.profiles);
  const shared = useAppearance((s) => s.sync);
  return (
    <>
      <div className="caps glist-h first">{t('appearance.spaces')}</div>
      <div className="glist nest">
        <Toggle icon="globe" cat="k-sky" label={t('appearance.sync')} note={t('appearance.syncNote')} on={shared} onChange={(on) => setSync(on, profiles.map((p) => p.id))} />
        {!shared && (
          <Choice<string>
            icon={scope ? 'globe' : 'monitor'}
            cat="k-acc"
            label={t('appearance.space')}
            value={scope ?? ''}
            options={[{ id: '', label: t('space.local') }, ...profiles.map((p) => ({ id: p.id, label: p.name }))]}
            onChange={(v) => pick(v || null)}
          />
        )}
      </div>
    </>
  );
}

/** Theme, text size and the background, which recolours the panels, borders and highlights with it. */
export function Appearance() {
  const profiles = useSpaces((s) => s.profiles);
  const active = useSpaces((s) => s.activeId);
  const shared = useAppearance((s) => s.sync);
  // The space being set; it starts as the one on screen. Changes below re-read the look.
  const [picked, setPicked] = useState<string | null | undefined>();
  useAppearance((s) => s.looks);
  useAppearance((s) => s.localTheme);
  useBackground();
  useBubble();
  const spaces = !spaceClient && profiles.length > 0;
  const wanted = picked === undefined ? active : picked;
  const scope = shared || !wanted || !profiles.some((p) => p.id === wanted) ? null : wanted;
  const look = lookOf(scope);
  const theme = look.theme;
  const setTheme = (next: Theme) => {
    if (next === theme) return;
    if (scope === effectiveScope()) useApp.getState().setTheme(next);
    else saveTheme(scope, next);
  };
  return (
    <Page title="appearance.title" note="appearance.note">
      {spaces && <SpacesRows scope={scope} pick={setPicked} />}
      <div className={cx('caps glist-h', !spaces && 'first')}>{t('appearance.display')}</div>
      <div className="glist nest">
        <Choice<Theme>
          icon={theme === 'dark' ? 'moon' : 'sun'}
          cat="k-acc"
          label={t('setup.theme')}
          value={theme}
          options={[{ id: 'light', label: t('setup.light') }, { id: 'dark', label: t('setup.dark') }]}
          onChange={setTheme}
        />
        <ScaleRow />
      </div>
      {!spaceClient && <BackgroundPicker scope={scope} theme={theme} chosen={look.background} />}
      {!spaceClient && <BubblePicker scope={scope} theme={theme} background={look.background} chosen={look.bubble} />}
    </Page>
  );
}
