// Whether one session continues by itself once a provider limit resets: as the global
// setting says, always or never. Picked in the session's title menu.
import { useEffect } from 'react';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { Icon } from './ui';

/** `null` follows the setting in Settings, General. */
export const AUTO_CONTINUE_CHOICES: (boolean | null)[] = [null, true, false];

export async function setSessionAutoContinue(id: string, value: boolean | null) {
  await transport.request({ type: 'SetSessionAutoContinue', session_id: id, auto_continue: value }).catch(useApp.getState().fail);
}

/** The label of a choice; the first one names what the global setting is now. */
export function autoContinueLabel(value: boolean | null, global: boolean | null): string {
  if (value === true) return t('autoContinue.on');
  if (value === false) return t('autoContinue.off');
  return global === null ? t('autoContinue.follow') : t('autoContinue.followIs', { state: t(global ? 'autoContinue.stateOn' : 'autoContinue.stateOff') });
}

export function SessionAutoContinue({ id, close }: { id: string; close: () => void }) {
  const current = useApp((s) => s.sessions[id]?.summary.auto_continue ?? null);
  const global = useApp((s) => s.limitSettings?.auto_continue ?? null);
  useEffect(() => {
    if (useApp.getState().limitSettings === null) void useApp.getState().loadLimitSettings();
  }, []);
  return (
    <>
      <div className="mh caps">{t('autoContinue.session')}</div>
      {AUTO_CONTINUE_CHOICES.map((value) => {
        const on = current === value;
        return (
          <button
            key={String(value)}
            type="button"
            role="menuitemradio"
            aria-checked={on}
            data-act={`auto-continue-${String(value)}`}
            className={cx('mi', on && 'is-sel')}
            onClick={() => {
              void setSessionAutoContinue(id, value);
              close();
            }}
          >
            <Icon name="hourglass" size="sm" /><span className="trunc">{autoContinueLabel(value, global)}</span>
            {on && <span className="end"><Icon name="check" size="sm" /></span>}
          </button>
        );
      })}
    </>
  );
}
