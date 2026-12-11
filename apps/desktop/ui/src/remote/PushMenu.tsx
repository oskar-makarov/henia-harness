// Notifications in the phone's session menu: the only place that asks for the permission.
import { useEffect, useState } from 'react';
import { t } from '../i18n';
import { Icon } from '../components/ui';
import { useApp } from '../state/store';
import { disablePush, enablePush, pushState, type PushState } from './push';

const NOTES = { unsupported: 'push.unsupported', install: 'push.install', denied: 'push.denied', on: 'push.enabled' } as const;

export function PushMenu() {
  const [state, setState] = useState<PushState | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    void pushState().then(setState).catch(() => setState('unsupported'));
  }, []);
  if (!state) return null;
  const run = (change: () => Promise<PushState>) => {
    setBusy(true);
    change()
      .then(setState)
      .catch(() => useApp.getState().fail(new Error(t('push.failed'))))
      .finally(() => setBusy(false));
  };
  return (
    <>
      <div className="mh caps">{t('push.title')}</div>
      {(state === 'off' || state === 'on') && (
        <button type="button" role="menuitem" className="mi" data-act="push" disabled={busy} onClick={() => run(state === 'on' ? disablePush : enablePush)}>
          <Icon name="megaphone" size="sm" /><span className="trunc">{t(state === 'on' ? 'push.off' : 'push.on')}</span>
        </button>
      )}
      {state !== 'off' && <p className="push-note xs t3">{t(NOTES[state])}</p>}
    </>
  );
}
