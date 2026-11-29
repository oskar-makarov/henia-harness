// Settings: the system-wide shortcut of Quick Entry. Recording takes the next key press
// with its modifiers; the shell registers it and says when another program holds it.
import { useEffect, useState, type KeyboardEvent } from 'react';
import { t } from '../i18n';
import { isDesktop } from '../transport';
import { cx } from '../lib/format';
import { isMac } from './WindowControls';
import { Icon } from './ui';

export interface QuickStatus {
  key: string;
  active: boolean;
  error: string | null;
}

const DEFAULT_KEY = 'Ctrl+Alt+Space';
const DEMO = new URLSearchParams(globalThis.location?.search ?? '').has('mock');
const invoke = async <T,>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

const NAMES: Record<string, string> = { ' ': 'Space', ArrowUp: 'Up', ArrowDown: 'Down', ArrowLeft: 'Left', ArrowRight: 'Right', Escape: 'Esc' };

/** A key press as a shortcut string, `null` while only modifiers are down. */
export function shortcutOf(e: Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey'>): string | null {
  if (['Control', 'Alt', 'Shift', 'Meta', 'AltGraph'].includes(e.key)) return null;
  const mods = [e.ctrlKey && 'Ctrl', e.altKey && 'Alt', e.shiftKey && 'Shift', e.metaKey && (isMac ? 'Cmd' : 'Super')].filter(Boolean) as string[];
  // The physical key, so Alt and Shift do not change the letter.
  const key = /^Key[A-Z]$/.test(e.code) ? e.code.slice(3) : /^Digit\d$/.test(e.code) ? e.code.slice(5) : (NAMES[e.key] ?? (e.key.length === 1 ? e.key.toUpperCase() : e.key));
  return [...mods, key].join('+');
}

/** How a shortcut is shown: Cmd and Option on macOS. */
export const showKey = (key: string) => (isMac ? key.replace('Alt', 'Option') : key).split('+').join(' ');

export function QuickKeyGroup() {
  // The showcase on demo data shows the group too.
  const [status, setStatus] = useState<QuickStatus | null>(!isDesktop && DEMO ? { key: DEFAULT_KEY, active: true, error: null } : null);
  const [recording, setRecording] = useState(false);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (isDesktop) void invoke<QuickStatus>('get_quick_status').then(setStatus);
  }, []);
  if (!status) return null;
  const save = async (key: string) => {
    setBusy(true);
    setStatus(isDesktop ? await invoke<QuickStatus>('set_quick_key', { key }) : { key, active: !!key, error: null });
    setBusy(false);
    setRecording(false);
  };
  const onKey = (e: KeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === 'Escape' && !e.ctrlKey && !e.altKey && !e.metaKey) return setRecording(false);
    const key = shortcutOf(e);
    if (key) void save(key);
  };
  return (
    <>
      <div className="caps glist-h">{t('quick.title')}</div>
      <div className="glist nest">
        <div className="gi">
          <span className="tool-ic k-sky"><Icon name="arrow" /></span>
          <span className="gi-t">
            <span>{t('general.quickKey')}</span>
            <small>{t('general.quickKeyNote')}</small>
            {status.error && <small className="del" role="alert">{t('general.quickKeyConflict', { error: status.error })}</small>}
          </span>
          <span className="row gap-1">
            <button
              type="button"
              className={cx('btn btn-secondary btn-sm qk-rec', recording && 'is-selected')}
              aria-pressed={recording}
              aria-label={recording ? t('general.quickKeyRecord') : `${t('general.quickKey')}: ${status.key ? showKey(status.key) : t('general.quickKeyIsOff')}. ${t('general.quickKeyChange')}`}
              disabled={busy}
              onClick={() => setRecording(!recording)}
              onKeyDown={onKey}
              onBlur={() => setRecording(false)}
            >
              {recording ? t('general.quickKeyRecord') : status.key ? <kbd>{showKey(status.key)}</kbd> : t('general.quickKeyIsOff')}
            </button>
            {status.key ? (
              <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => void save('')}>{t('general.quickKeyOff')}</button>
            ) : (
              <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => void save(DEFAULT_KEY)}>{t('general.quickKeyReset', { key: showKey(DEFAULT_KEY) })}</button>
            )}
          </span>
        </div>
      </div>
    </>
  );
}
