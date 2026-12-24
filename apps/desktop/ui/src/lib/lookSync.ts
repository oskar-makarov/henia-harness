// A paired phone wears the look of the computer: the computer keeps its theme and
// backgrounds in the core, the phone reads them when it connects and when it comes back.
import { useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { lookOf, setBackground, setBubble, useAppearance, useBackground, useBubble } from './appearance';
import { isBackground, isBubble, type Theme } from './backgrounds';
import { spaceClient } from './spaceClient';

const THEMES: Theme[] = ['dark', 'light'];

export function syncLookWithPhone() {
  // A page inside an Office frame takes its look from the page around it.
  if (spaceClient) return;
  return remoteClient ? takeLook() : shareLook();
}

function shareLook() {
  let sent = '';
  const send = () => {
    const local = lookOf(null);
    const look = { theme: local.theme, dark: local.backgrounds.dark, light: local.backgrounds.light, bubble_dark: local.bubbles.dark, bubble_light: local.bubbles.light };
    const key = JSON.stringify(look);
    if (key === sent || useApp.getState().connection !== 'open') return;
    sent = key;
    void transport.request({ type: 'SetLook', look }).catch(() => { sent = ''; });
  };
  const watching = [useAppearance.subscribe(send), useBackground.subscribe(send), useBubble.subscribe(send), useApp.subscribe((state, before) => { if (state.connection !== before.connection) send(); })];
  send();
  return () => watching.forEach((stop) => stop());
}

function takeLook() {
  const pull = () => {
    if (useApp.getState().connection !== 'open') return;
    void transport.request({ type: 'GetLook' }).then(({ look }) => {
      if (!look) return;
      for (const theme of THEMES) if (isBackground(theme, look[theme])) setBackground(theme, look[theme], null);
      if (isBubble(look.bubble_dark)) setBubble('dark', look.bubble_dark, null);
      if (isBubble(look.bubble_light)) setBubble('light', look.bubble_light, null);
      if (look.theme === 'dark' || look.theme === 'light') useApp.getState().setTheme(look.theme);
    }).catch(() => {}); // An older computer keeps no look: the phone keeps its own.
  };
  const visible = () => { if (document.visibilityState === 'visible') pull(); };
  const stop = useApp.subscribe((state, before) => { if (state.connection !== before.connection) pull(); });
  document.addEventListener('visibilitychange', visible);
  pull();
  return () => { stop(); document.removeEventListener('visibilitychange', visible); };
}
