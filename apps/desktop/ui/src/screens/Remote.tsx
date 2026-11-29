// Remote access: Henia on the local network, pairing a phone by code or QR, paired devices.
import { useCallback, useEffect, useMemo, useState } from 'react';
import qrcode from 'qrcode-generator';
import type { NetworkSettings } from '@protocol/NetworkSettings';
import type { Pairing } from '@protocol/Pairing';
import type { Device } from '@protocol/Device';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { fmtAgo, fmtSpan, fmtWhen } from '../lib/format';
import { Toggle } from '../components/rows';
import { Icon, useNow } from '../components/ui';
import { Page } from './Settings';
import { RelaySection } from './RemoteRelay';

/** A QR code drawn as one path, dark on light in both themes so phones read it. */
export function Qr({ text, label }: { text: string; label: string }) {
  const { d, n } = useMemo(() => {
    const q = qrcode(0, 'M');
    q.addData(text);
    q.make();
    const size = q.getModuleCount();
    let path = '';
    for (let r = 0; r < size; r++) for (let c = 0; c < size; c++) if (q.isDark(r, c)) path += `M${c} ${r}h1v1h-1z`;
    return { d: path, n: size };
  }, [text]);
  return (
    <svg className="qr" viewBox={`-2 -2 ${n + 4} ${n + 4}`} role="img" aria-label={label} shapeRendering="crispEdges">
      <path d={d} />
    </svg>
  );
}

function PairingCard({ pairing, onNew }: { pairing: Pairing; onNew: () => void }) {
  const now = useNow();
  const left = pairing.expires_at - now;
  if (left <= 0) {
    return (
      <div className="pair nest">
        <p className="t2">{t('remote.expired')}</p>
        <button type="button" className="btn btn-secondary btn-sm" onClick={onNew}><Icon name="refresh" size="sm" />{t('remote.newCode')}</button>
      </div>
    );
  }
  return (
    <div className="pair nest">
      {pairing.url && <Qr text={pairing.url} label={t('remote.qr')} />}
      <div className="pair-t">
        <span className="caps">{t('remote.code')}</span>
        <b className="pair-code mono">{pairing.code.replace(/^(\d{3})(\d{3})$/, '$1 $2')}</b>
        <p className="xs t2">{pairing.url ? t('remote.scan') : t('remote.noUrl')}</p>
        {pairing.url && <code className="cmd path xs">{pairing.url.replace(/[?#].*$/, '')}</code>}
        <p className="xs t3 num">{t('remote.expires', { time: fmtSpan(left) })}</p>
      </div>
    </div>
  );
}

export function Remote() {
  const fail = useApp((s) => s.fail);
  const [net, setNet] = useState<{ settings: NetworkSettings; address: string | null; encrypted: boolean } | null>(null);
  const [pairing, setPairing] = useState<Pairing | null>(null);
  const [devices, setDevices] = useState<Device[]>([]);
  const loadDevices = useCallback(() => {
    transport.request({ type: 'ListDevices' }).then((r) => setDevices(r.devices), () => undefined);
  }, []);
  useEffect(() => {
    transport.request({ type: 'GetNetworkSettings' }).then((r) => setNet({ settings: r.settings, address: r.address, encrypted: r.encrypted }), () => undefined);
    loadDevices();
  }, [loadDevices]);

  const setEnabled = (enabled: boolean) => {
    if (!net) return;
    transport.request({ type: 'SetNetworkSettings', settings: { ...net.settings, enabled } }).then((r) => setNet({ settings: r.settings, address: r.address, encrypted: r.encrypted }), fail);
    if (!enabled) setPairing(null);
  };
  const pair = () => transport.request({ type: 'StartPairing' }).then((r) => setPairing(r.pairing), fail);
  const revoke = (id: string) => transport.request({ type: 'RevokeDevice', device_id: id }).then(loadDevices, fail);

  return (
    <Page title="remote.title" note="remote.note">
      <RelaySection />
      <div className="caps glist-h">{t('remote.network')}</div>
      <div className="glist nest">
        {net ? (
          <Toggle icon="phone" cat="k-sky" label={t('remote.enable')} note={net.settings.enabled && net.address ? t('remote.listening', { address: net.address }) : t('remote.enableNote')} on={net.settings.enabled} onChange={setEnabled} />
        ) : (
          <p className="xs t3 glist-note">{t('remote.missing')}</p>
        )}
      </div>
      <p className="xs t3 glist-note row gap-1"><Icon name="lock" size="sm" />{t('remote.privacy')}</p>
      {net?.settings.enabled && !net.encrypted && (
        <div className="alert warn nest remote-warn">
          <Icon name="alert" />
          <div className="grow"><b>{t('remote.unencrypted')}</b><p>{t('remote.unencryptedNote')}</p></div>
        </div>
      )}

      {net?.settings.enabled && (
        <>
          <div className="caps glist-h">{t('remote.pair')}</div>
          {pairing ? <PairingCard pairing={pairing} onNew={() => void pair()} /> : (
            <div className="glist nest">
              <div className="gi">
                <span className="tool-ic k-acc"><Icon name="key" /></span>
                <span className="gi-t"><span className="trunc">{t('remote.pairDevice')}</span><small>{t('remote.pairNote')}</small></span>
                <button type="button" className="btn btn-primary btn-sm" onClick={() => void pair()}>{t('remote.showCode')}</button>
              </div>
            </div>
          )}
        </>
      )}

      <div className="caps glist-h">{t('remote.devices')}</div>
      {devices.length ? (
        <div className="glist nest">
          {devices.map((d) => (
            <div key={d.id} className="gi">
              <span className="tool-ic k-plum"><Icon name="phone" /></span>
              <span className="gi-t"><span className="trunc">{d.name}</span><small className="trunc">{t('remote.deviceNote', { paired: fmtWhen(d.paired_at), seen: d.last_seen ? fmtAgo(d.last_seen) : t('remote.never') })}</small></span>
              <button type="button" className="btn btn-ghost btn-sm del" onClick={() => void revoke(d.id)}>{t('remote.revoke')}</button>
            </div>
          ))}
        </div>
      ) : (
        <p className="xs t3 glist-note">{t('remote.noDevices')}</p>
      )}
    </Page>
  );
}
