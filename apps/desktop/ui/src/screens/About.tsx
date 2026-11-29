// About: versions, where the data lives, the license and the way back into the first run.
import { useEffect, useState } from 'react';
import type { AppInfo } from '@protocol/AppInfo';
import { useApp } from '../state/store';
import { restartSetup } from '../state/setup';
import { feature } from '../lib/privacy';
import { transport } from '../transport';
import { t } from '../i18n';
import { shell } from '../lib/shell';
import { useUpdates } from '../lib/updates';
import { CopyButton, Icon } from '../components/ui';
import { Page } from './Settings';

const REPO = 'https://github.com/oskar-makarov/henia-harness';
const LICENSE = 'MIT OR Apache-2.0';

function Row(p: { icon: string; cat: string; label: string; value: string; mono?: boolean; copy?: boolean }) {
  return (
    <div className="gi">
      <span className={`tool-ic ${p.cat}`}><Icon name={p.icon} /></span>
      <span className="gi-t"><span className="trunc">{p.label}</span><small className={p.mono ? 'mono trunc' : 'trunc'}>{p.value}</small></span>
      {p.copy ? <CopyButton text={p.value} /> : <span />}
    </div>
  );
}

export function About() {
  const setView = useApp((s) => s.setView);
  const app = useUpdates((s) => s.view?.current ?? null);
  const [info, setInfo] = useState<AppInfo | null>(null);
  useEffect(() => {
    let live = true;
    transport.request({ type: 'GetAppInfo' }).then((r) => live && setInfo(r.info), () => undefined);
    return () => {
      live = false;
    };
  }, []);
  const open = () => (shell ? void shell.openUrl(REPO) : void window.open(REPO, '_blank', 'noopener'));
  const again = () => {
    feature('setup_again');
    restartSetup();
    setView('welcome');
  };

  return (
    <Page title="settings.about" note="about.note">
      <div className="caps glist-h first">{t('about.versions')}</div>
      <div className="glist nest">
        {app && <Row icon="info" cat="k-acc" label={t('about.app')} value={app} mono />}
        {info && <Row icon="cpu" cat="k-sea" label={t('about.core')} value={t('about.coreValue', { version: info.core_version, protocol: info.protocol_version })} mono />}
        {info && <Row icon="monitor" cat="k-sky" label={t('about.os')} value={info.os} />}
      </div>

      {info && (
        <>
          <div className="caps glist-h">{t('about.data')}</div>
          <div className="glist nest">
            <Row icon="folder" cat="k-clay" label={t('about.dataPath')} value={info.data_path} mono copy />
            <Row icon="lock" cat="k-moss" label={t('about.mode')} value={t(info.portable ? 'about.portable' : 'about.installed')} />
          </div>

          <div className="caps glist-h">{t('about.harnesses')}</div>
          <div className="glist nest">
            {info.harnesses.map((h) => (
              <Row key={h.id} icon="term" cat="k-plum" label={h.name} value={[h.version, h.executable].filter(Boolean).join(' · ') || t('about.notFound')} mono={!!h.executable} />
            ))}
            {!info.harnesses.length && <p className="xs t3 glist-note">{t('about.noHarnesses')}</p>}
          </div>
        </>
      )}

      <div className="caps glist-h">{t('about.project')}</div>
      <div className="glist nest">
        <Row icon="file" cat="k-sea" label={t('about.license')} value={LICENSE} />
        <div className="gi">
          <span className="tool-ic k-sky"><Icon name="branch" /></span>
          <span className="gi-t"><span className="trunc">{t('about.repo')}</span><small className="mono trunc">{REPO}</small></span>
          <button type="button" className="btn btn-ghost btn-sm" onClick={open}><Icon name="ext" size="sm" />{t('about.openRepo')}</button>
        </div>
      </div>

      <div className="caps glist-h">{t('setup.again')}</div>
      <div className="glist nest">
        <div className="gi">
          <span className="tool-ic k-acc"><Icon name="refresh" /></span>
          <span className="gi-t"><span className="trunc">{t('setup.again')}</span><small>{t('about.againNote')}</small></span>
          <button type="button" className="btn btn-secondary btn-sm" onClick={again}>{t('about.againRun')}</button>
        </div>
      </div>
    </Page>
  );
}
