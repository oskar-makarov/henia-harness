// Privacy: the choice about usage data, the full list of what may be sent, what was sent
// exactly as it went out, the install id and the privacy page of the update server.
import { useEffect, useState } from 'react';
import { t } from '../i18n';
import { cx, fmtWhen } from '../lib/format';
import { shell } from '../lib/shell';
import { onCard } from '../lib/card';
import { CollectedList } from '../components/Collected';
import { ConsentDialog } from '../components/ConsentDialog';
import type { TelemetryBatch } from '@protocol/TelemetryBatch';
import { PRIVACY_URL, usePrivacy } from '../lib/privacy';
import { Toggle } from '../components/rows';
import { CopyButton, Icon } from '../components/ui';
import { Page } from './Settings';

/** A batch as it went out: when, how many events, how the server took it, and the body. */
function Batch({ b }: { b: TelemetryBatch }) {
  const [open, setOpen] = useState(false);
  const count = (() => {
    try {
      return (JSON.parse(b.body) as { events?: unknown[] }).events?.length ?? 0;
    } catch {
      return 0;
    }
  })();
  return (
    <div className="gi col-batch clk" onClick={onCard(() => setOpen(!open))}>
      <span className={cx('tool-ic', b.status !== null && b.status < 300 ? 'k-moss' : 'k-clay')}><Icon name={b.status !== null && b.status < 300 ? 'check' : 'alert'} /></span>
      <span className="gi-t">
        <span className="row gap-1"><span className="med">{fmtWhen(b.at)}</span><span className="xs t3">{t('privacy.batch', { count })}</span></span>
        <small>{b.status === null ? t('privacy.status.unreachable') : b.status < 300 ? t('privacy.status.ok') : t('privacy.status.failed', { status: b.status })} · <span className="mono">{b.url}</span></small>
        {open && <pre className="raw col-json scroll">{b.body}</pre>}
      </span>
      <span className="row gap-1 col-acts">
        <button type="button" className="btn btn-ghost btn-sm" aria-expanded={open} onClick={() => setOpen(!open)}>{t(open ? 'privacy.hideJson' : 'privacy.showJson')}</button>
        <CopyButton text={b.body} />
      </span>
    </div>
  );
}

function Sent() {
  const status = usePrivacy((s) => s.status);
  const sent = usePrivacy((s) => s.sent);
  useEffect(() => {
    void usePrivacy.getState().loadSent();
  }, [status?.consent, status?.install_id, status?.pending]);
  if (!status || !sent) return <div className="skel w55" />;
  if (status.consent !== 'on' && !sent.pending.length && !sent.batches.length) {
    return <div className="empty nest"><span className="ic"><Icon name="shield" /></span><b>{t('privacy.nothing')}</b><p>{t('privacy.nothingText')}</p></div>;
  }
  return (
    <div className="stack">
      <div className="glist nest">
        <div className="gi col-batch">
          <span className="tool-ic k-sky"><Icon name="queue" /></span>
          <span className="gi-t">
            <span className="med">{sent.pending.length ? t('privacy.pending', { count: sent.pending.length }) : t('privacy.noPending')}</span>
            {sent.pending.length > 0 && <pre className="raw col-json scroll">{sent.pending.join('\n')}</pre>}
          </span>
          {sent.pending.length > 0 ? <CopyButton text={sent.pending.join('\n')} /> : <span />}
        </div>
      </div>
      <div className="caps glist-h">{t('privacy.batches')}</div>
      {sent.batches.length ? <div className="glist nest">{sent.batches.map((b) => <Batch key={`${b.at}-${b.body.length}`} b={b} />)}</div> : <p className="xs t3">{t('privacy.noBatches')}</p>}
    </div>
  );
}

export function Privacy() {
  const status = usePrivacy((s) => s.status);
  const schema = usePrivacy((s) => s.schema);
  const error = usePrivacy((s) => s.error);
  const { load, loadSchema, setConsent, resetId } = usePrivacy.getState();
  const [busy, setBusy] = useState(false);
  const [asking, setAsking] = useState(false);
  useEffect(() => {
    void load();
    void loadSchema();
  }, [load, loadSchema]);
  const open = () => (shell ? void shell.openUrl(PRIVACY_URL) : void window.open(PRIVACY_URL, '_blank', 'noopener'));
  const on = status?.consent === 'on';
  const decided = status?.decided_at ?? null;
  const since = decided ? t(on ? 'privacy.onSince' : 'privacy.offSince', { date: fmtWhen(decided) }) : status?.consent === 'unset' ? t('privacy.unset') : t(on ? 'privacy.on' : 'privacy.off');
  const change = async (next: boolean) => {
    // A yes is asked as on the first run, with the summary of past usage to opt into.
    if (next) return setAsking(true);
    setBusy(true);
    await setConsent(next).catch(() => undefined);
    setBusy(false);
  };

  return (
    <Page title="settings.privacy" note="privacy.note">
      {error && !status && <div className="alert nest warn"><Icon name="alert" /><div className="grow"><b>{t('privacy.unavailable', { message: error })}</b></div></div>}
      {status && (
        <>
          <div className="caps glist-h first">{t('privacy.choice')}</div>
          <div className={cx('glist nest', busy && 'is-busy')}>
            <Toggle icon="chart" cat="k-acc" label={t('privacy.share')} note={since} on={on} onChange={(v) => void change(v)} />
          </div>
          <p className="xs t3 glist-note">{t('consent.text')}</p>
          {on && status.past !== 'no' && <p className="xs t2 row gap-1 privacy-past"><Icon name={status.past === 'sent' ? 'check' : 'clock'} size="sm" />{t(status.past === 'sent' ? 'privacy.past.sent' : 'privacy.past.wanted')}</p>}
          {asking && <ConsentDialog onDone={() => setAsking(false)} />}

          <div className="subh"><span className="semi">{t('privacy.collected')}</span><span className="xs t3 trunc">{t('privacy.collectedNote')}</span></div>
          {schema ? <CollectedList schema={schema} /> : <div className="skel w55" />}

          <div className="subh"><span className="semi">{t('privacy.sent')}</span><span className="xs t3 trunc">{t('privacy.sentNote')}</span></div>
          <Sent />

          <div className="caps glist-h">{t('privacy.id')}</div>
          <div className="glist nest">
            <div className="gi">
              <span className="tool-ic k-plum"><Icon name="key" /></span>
              <span className="gi-t"><span className="trunc">{t('privacy.id')}</span><small className={cx('trunc', status.install_id && 'mono')}>{status.install_id ?? t('privacy.noId')}</small><small>{t(status.install_id ? 'privacy.resetNote' : 'privacy.idNote')}</small></span>
              <span className="row gap-1">
                {status.install_id && <CopyButton text={status.install_id} />}
                <button type="button" className="btn btn-secondary btn-sm" disabled={!status.install_id} onClick={() => void resetId()}><Icon name="refresh" size="sm" />{t('privacy.resetId')}</button>
              </span>
            </div>
          </div>

          <div className="caps glist-h">{t('privacy.page')}</div>
          <div className="glist nest">
            <div className="gi clk" onClick={onCard(open)}>
              <span className="tool-ic k-sky"><Icon name="lock" /></span>
              <span className="gi-t"><span className="trunc">{t('privacy.page')}</span><small className="mono trunc">{PRIVACY_URL}</small></span>
              <button type="button" className="btn btn-ghost btn-sm" onClick={open}><Icon name="ext" size="sm" />{t('privacy.open')}</button>
            </div>
          </div>
        </>
      )}
    </Page>
  );
}
