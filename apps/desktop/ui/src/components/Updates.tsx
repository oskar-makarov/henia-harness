import { useState } from 'react';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { fmtDecimal, fmtWhen } from '../lib/format';
import { useUpdates, type Channel, type UpdateStatus, type UpdateView } from '../lib/updates';
import { Markdown } from './Markdown';
import { CopyButton, Icon, Modal } from './ui';
import { spaceClient, tellSpaceHost, useSpaceHistory } from '../lib/spaceClient';

const AT_WORK = new Set(['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance']);

/** Megabytes received of the total, for the download line. */
const mb = (bytes: number) => fmtDecimal(bytes / 1_000_000);

/** One line on what the updater does now; `null` when there is nothing to say. */
export function updateLine(s: UpdateStatus): string | null {
  switch (s.state) {
    case 'checking':
      return t('update.checking');
    case 'up_to_date':
      return t('update.upToDate');
    case 'downloading':
      return s.total ? t('update.downloadingOf', { version: s.version, received: mb(s.received), total: mb(s.total) }) : t('update.downloading', { version: s.version });
    case 'ready':
      return t('update.ready', { version: s.version });
    case 'error':
      return s.message;
    case 'idle':
      return null;
  }
}

/** Release notes in a dialog. */
export function WhatsNew({ version, notes, onClose }: { version: string; notes: string; onClose: () => void }) {
  return (
    <Modal title={t('update.notesTitle', { version })} onClose={onClose} footer={<button type="button" className="btn btn-secondary" onClick={onClose}>{t('common.close')}</button>}>
      {notes.trim() ? <Markdown text={notes} /> : <p className="t2">{t('update.noNotes')}</p>}
    </Modal>
  );
}

/**
 * The update state of this app. Inside a workspace the client has no updater of its own:
 * the desktop shell around it updates Henia, so the client shows the shell's state and
 * asks the shell to check, change settings or install.
 */
export function useUpdateView(): UpdateView | null {
  const local = useUpdates((x) => x.view);
  const host = useSpaceHistory((x) => x.update);
  return spaceClient ? host : local;
}

export const updateActions = {
  check: () => (spaceClient ? tellSpaceHost('update-check') : useUpdates.getState().check()),
  setSettings: (channel: Channel, auto: boolean) => (spaceClient ? tellSpaceHost('update-settings', { channel, auto }) : useUpdates.getState().setSettings(channel, auto)),
  install: () => (spaceClient ? tellSpaceHost('update') : useUpdates.getState().ask(true)),
};

/**
 * Show a known update while it downloads, then keep it until it is installed.
 * Only verified downloads open the install dialog; other states open update settings.
 */
export function UpdateEntry() {
  const view = useUpdateView();
  if (!view) return null;
  const ready = view.ready;
  const downloading = view.status.state === 'downloading' ? view.status : null;
  const failed = view.status.state === 'error' && view.status.kind !== 'network';
  if (!ready && !downloading && !failed) return null;
  const label = ready ? t('update.sidebar', { version: ready.version }) : downloading ? t('update.downloading', { version: downloading.version }) : t('update.title');
  return (
    <button type="button" className="nav nav-update" data-tip={updateLine(view.status) ?? label} onClick={() => ready ? updateActions.install() : useApp.getState().setView('updates')}>
      <Icon name={failed && !ready ? 'alert' : 'down-to'} /><span className="trunc">{label}</span>
      {!ready && downloading?.total ? <span className="end"><span className="n num">{Math.min(100, Math.round(downloading.received / downloading.total * 100))}%</span></span> : null}
    </button>
  );
}

/**
 * Restart and update, or Later. Nothing is installed until the user agrees here; Later only
 * closes the dialog, and quitting Henia with the update waiting installs it at the next start.
 */
export function UpdateDialog() {
  const ready = useUpdates((x) => x.view?.ready);
  const s = useUpdates((x) => x.view?.status);
  const asking = useUpdates((x) => x.asking);
  const { install, ask } = useUpdates.getState();
  const working = useApp((x) => x.summaries.filter((y) => y.kind !== 'subagent' && AT_WORK.has(y.state)).length);
  const [notes, setNotes] = useState(false);
  const [busy, setBusy] = useState(false);
  if (!asking || !ready) return null;
  // An install that failed says why here, with the manual download when there is one.
  const failed = s?.state === 'error' && s.kind !== 'network' ? s : null;
  const close = () => {
    setNotes(false);
    ask(false);
  };
  const restart = () => {
    setBusy(true);
    void install().catch(() => setBusy(false));
  };
  return (
    <Modal
      title={t('update.dialogTitle', { version: ready.version })}
      onClose={close}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={close}>{t('update.later')}</button>
          <button type="button" className="btn btn-primary" disabled={busy} onClick={restart}>
            {busy && <span className="spin" />}{working ? t('update.updateNow') : t('update.restart')}
          </button>
        </>
      }
    >
      <div className="update-dialog">
        <p className="t2">{t('update.dialogNote')}</p>
        {working > 0 && (
          <div className="alert warn"><Icon name="alert" /><p>{t('update.sessionsStop', { count: working })}</p></div>
        )}
        {failed && (
          <div className="alert bad">
            <Icon name="alert" />
            <div className="grow">
              <p>{failed.message}</p>
              {failed.manual_url && <div className="row gap-1 mt-2"><span className="chip mono trunc">{failed.manual_url}</span><CopyButton text={failed.manual_url} label={t('update.copyLink')} /></div>}
            </div>
          </div>
        )}
        {notes ? (
          <div className="update-notes">{ready.notes.trim() ? <Markdown text={ready.notes} /> : <p className="t2">{t('update.noNotes')}</p>}</div>
        ) : (
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setNotes(true)}><Icon name="list" size="sm" />{t('update.whatsNew')}</button>
        )}
      </div>
    </Modal>
  );
}

/** The state of updates in settings: version, channel, automatic checks, Check now. */
export function UpdateStatusRow() {
  const view = useUpdateView();
  const { check, install } = updateActions;
  const [notes, setNotes] = useState(false);
  if (!view) return <p className="xs t3 glist-note">{t('update.desktopOnly')}</p>;
  const s = view.status;
  const line = updateLine(s);
  return (
    <div className="update-row">
      <div className="row gap-2">
        <span className="grow">
          <span className="med">{t('update.current', { version: view.current })}</span>
          <small className="t3">{view.portable ? t('update.portable') : t('update.installed')}{view.last_check !== null && ` · ${t('update.lastCheck', { when: fmtWhen(view.last_check) })}`}</small>
        </span>
        {view.ready ? (
          <>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setNotes(true)}>{t('update.whatsNew')}</button>
            <button type="button" className="btn btn-primary btn-sm" onClick={install}>{t('update.restart')}</button>
          </>
        ) : (
          <button type="button" className="btn btn-secondary btn-sm" disabled={s.state === 'checking' || s.state === 'downloading'} onClick={check}>
            {s.state === 'checking' ? <span className="spin" /> : <Icon name="refresh" size="sm" />}{t('update.checkNow')}
          </button>
        )}
      </div>
      {s.state === 'downloading' && (
        <div className={s.total ? 'bar-p' : 'bar-p ind'} role="progressbar" aria-valuenow={s.received} aria-valuemin={0} aria-valuemax={s.total ?? undefined}>
          <i style={s.total ? { width: `${(s.received / s.total) * 100}%` } : undefined} />
        </div>
      )}
      {line && <p className={s.state === 'error' && s.kind !== 'network' ? 'xs del' : 'xs t3'}>{line}</p>}
      {s.state === 'error' && s.manual_url && (
        <div className="row gap-1"><span className="chip mono trunc">{s.manual_url}</span><CopyButton text={s.manual_url} label={t('update.copyLink')} /></div>
      )}
      {notes && view.ready && <WhatsNew version={view.ready.version} notes={view.ready.notes} onClose={() => setNotes(false)} />}
    </div>
  );
}
