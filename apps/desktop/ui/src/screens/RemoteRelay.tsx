// Remote access from anywhere, through the relay (docs/remote.md): the switch, the QR code
// with a one-time pairing link, the paired phones with who is online, revoking, the
// connect notification, and the relay address for people who run their own.
import { useEffect, useRef, useState } from 'react';
import type { RemotePairing, RemoteStatus } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx, fmtAgo, fmtSpan, fmtWhen } from '../lib/format';
import { Toggle } from '../components/rows';
import { Icon, useNow } from '../components/ui';
import { Qr } from './Remote';

const hostOf = (url: string) => {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
};

function PairingCard({ pairing, onNew }: { pairing: RemotePairing; onNew: () => void }) {
  const now = useNow();
  const [copied, setCopied] = useState(false);
  const left = pairing.expires_at - now;
  if (left <= 0) {
    return (
      <div className="pair nest">
        <p className="t2">{t('remote.expired')}</p>
        <button type="button" className="btn btn-secondary btn-sm" onClick={onNew}><Icon name="refresh" size="sm" />{t('remote.newCode')}</button>
      </div>
    );
  }
  const copy = () =>
    navigator.clipboard?.writeText(pairing.link).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  return (
    <div className="pair nest">
      <Qr text={pairing.link} label={t('relay.qr')} />
      <div className="pair-t">
        <p className="xs t2">{t('relay.pairNote')}</p>
        <button type="button" className="btn btn-secondary btn-sm" onClick={() => void copy()}><Icon name={copied ? 'check' : 'copy'} size="sm" />{copied ? t('relay.copied') : t('relay.copy')}</button>
        <p className="xs t3">{t('relay.linkNote')}</p>
        <p className="xs t3 num">{t('remote.expires', { time: fmtSpan(left) })}</p>
      </div>
    </div>
  );
}

export function RelaySection() {
  const fail = useApp((s) => s.fail);
  const [status, setStatus] = useState<RemoteStatus | null>(null);
  const [pairing, setPairing] = useState<RemotePairing | null>(null);
  const [address, setAddress] = useState('');
  const pairedBefore = useRef(0);

  useEffect(() => {
    transport.request({ type: 'GetRemote' }).then((r) => {
      setStatus(r.status);
      setAddress(r.status.settings.relay_url);
    }, () => undefined);
    return transport.subscribe((_id, e) => {
      if (e.type !== 'RemoteUpdated') return;
      setStatus(e.status);
      // A phone just paired: the code is used up.
      if (e.status.devices.length > pairedBefore.current) setPairing(null);
    });
  }, []);

  if (!status) return null;
  const { settings } = status;
  const host = hostOf(settings.relay_url);
  const apply = (r: { status: RemoteStatus }) => {
    setStatus(r.status);
    setAddress(r.status.settings.relay_url);
  };
  const save = (next: Partial<RemoteStatus['settings']>) => transport.request({ type: 'SetRemote', settings: { ...settings, ...next } }).then(apply, fail);
  const pair = () => {
    pairedBefore.current = status.devices.length;
    transport.request({ type: 'StartRemotePairing' }).then((r) => setPairing(r.pairing), fail);
  };
  const note = !settings.enabled
    ? t('relay.off')
    : status.online
      ? t('relay.online', { host })
      : status.error
        ? t('relay.error', { error: status.error })
        : t('relay.connecting', { host });

  return (
    <>
      <div className="caps glist-h first">{t('relay.title')}</div>
      <div className="glist nest">
        <Toggle icon="globe" cat="k-sea" label={t('relay.enable')} note={note} on={settings.enabled} onChange={(enabled) => { if (!enabled) setPairing(null); void save({ enabled }); }} />
        {settings.enabled && (
          <Toggle icon="info" cat="k-sky" label={t('relay.notify')} note={t('relay.notifyNote')} on={settings.notify_connect} onChange={(notify_connect) => void save({ notify_connect })} />
        )}
      </div>
      <p className="xs t3 glist-note row gap-1"><Icon name="lock" size="sm" />{t('relay.privacy', { host })}</p>

      {settings.enabled && (
        <>
          <div className="caps glist-h">{t('relay.pair')}</div>
          {pairing ? <PairingCard pairing={pairing} onNew={pair} /> : (
            <div className="glist nest">
              <div className="gi">
                <span className="tool-ic k-acc"><Icon name="phone" /></span>
                <span className="gi-t"><span className="trunc">{t('relay.pair')}</span><small>{t('relay.pairNote')}</small></span>
                <button type="button" className="btn btn-primary btn-sm" disabled={!status.online} onClick={pair}>{t('relay.showQr')}</button>
              </div>
            </div>
          )}
        </>
      )}

      <div className="caps glist-h">{t('relay.phones')}</div>
      {status.devices.length ? (
        <div className="glist nest">
          {status.devices.map((d) => (
            <div key={d.id} className="gi">
              <span className="tool-ic k-plum"><Icon name="phone" /></span>
              <span className="gi-t">
                <span className="row gap-1"><span className="trunc">{d.name}</span>{d.online && <span className="dot" aria-hidden="true" />}</span>
                <small className={cx('trunc', d.online && 'okc')}>{d.online ? t('relay.onlineNow') : t('relay.lastSeen', { paired: fmtWhen(d.paired_at), seen: d.last_seen ? fmtAgo(d.last_seen) : t('remote.never') })}</small>
              </span>
              <button type="button" className="btn btn-ghost btn-sm del" onClick={() => transport.request({ type: 'RevokeRemoteDevice', device_id: d.id }).then(apply, fail)}>{t('remote.revoke')}</button>
            </div>
          ))}
        </div>
      ) : (
        <p className="xs t3 glist-note">{t('relay.noPhones')}</p>
      )}

      <details className="relay-adv">
        <summary className="caps glist-h">{t('relay.advanced')}</summary>
        <div className="glist nest">
          <form className="gi" onSubmit={(e) => { e.preventDefault(); void save({ relay_url: address.trim() }); }}>
            <span className="tool-ic k-clay"><Icon name="globe" /></span>
            <span className="gi-t">
              <label className="trunc" htmlFor="relay-address">{t('relay.address')}</label>
              <small>{t('relay.addressNote')}</small>
              <input id="relay-address" className="input mono" value={address} spellCheck={false} onChange={(e) => setAddress(e.target.value)} />
            </span>
            <button type="submit" className="btn btn-secondary btn-sm" disabled={address.trim() === settings.relay_url}>{t('relay.save')}</button>
          </form>
          <div className="gi">
            <span className="tool-ic k-rose"><Icon name="trash" /></span>
            <span className="gi-t"><span className="trunc">{t('relay.forget')}</span><small>{t('relay.forgetNote')}</small></span>
            <button type="button" className="btn btn-danger-quiet btn-sm" onClick={() => transport.request({ type: 'ForgetRemote' }).then((r) => { setPairing(null); apply(r); }, fail)}>{t('relay.forget')}</button>
          </div>
        </div>
      </details>
    </>
  );
}
