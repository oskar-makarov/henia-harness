import { useEffect, useState } from 'react';
import { isDesktop, remoteClient } from '../transport';
import { t } from '../i18n';
import { Icon } from './ui';
import { showcase } from '../lib/showcase';

/** macOS keeps its own traffic lights over the content; elsewhere the app draws the buttons. */
export const isMac = /Mac/.test(navigator.userAgent);
export const ownControls = !remoteClient && (isDesktop || showcase) && !isMac;

type AppWindow = import('@tauri-apps/api/window').Window;

/** Minimize, maximize or restore, close: in the app title bar on Windows and Linux. */
export function WindowControls() {
  const [win, setWin] = useState<AppWindow | null>(null);
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    if (!isDesktop || isMac) return;
    let stop: (() => void) | undefined;
    let live = true;
    void import('@tauri-apps/api/window').then(async ({ getCurrentWindow }) => {
      const w = getCurrentWindow();
      const sync = () => void w.isMaximized().then((m) => live && setMaximized(m));
      sync();
      stop = await w.onResized(sync);
      if (live) setWin(w);
      else stop();
    });
    return () => {
      live = false;
      stop?.();
    };
  }, []);

  if (!ownControls) return null;
  return (
    <div className="wctl" role="group" aria-label={t('window.label')}>
      <button type="button" className="wbtn" aria-label={t('window.minimize')} data-tip={t('window.minimize')} onClick={() => void win?.minimize()}>
        <Icon name="minus" size="sm" />
      </button>
      <button type="button" className="wbtn" aria-label={maximized ? t('window.restore') : t('window.maximize')} data-tip={maximized ? t('window.restore') : t('window.maximize')} onClick={() => void win?.toggleMaximize()}>
        <Icon name={maximized ? 'restore' : 'square'} size="sm" />
      </button>
      <button type="button" className="wbtn close" aria-label={t('window.close')} data-tip={t('window.close')} onClick={() => void win?.close()}>
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}
