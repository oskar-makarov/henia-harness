// The splash screen: the mark with a soft heartbeat, an indeterminate bar and the
// stage the start is in. Up only while the start takes long enough to notice.
import { useEffect, useState } from 'react';
import { t } from '../i18n';
import { dataFolder, fmtSize, problemText } from '../lib/dataFolder';
import { pickFolder } from '../lib/folder';
import { cx } from '../lib/format';
import { useStartup } from '../lib/startup';
import { shell } from '../lib/shell';
import { Icon, Mark } from './ui';

/** How long the splash screen takes to fade once the app is ready. */
const FADE = 220;

export function Splash() {
  const { stage, error, splash, done, progress, missing } = useStartup();
  const [gone, setGone] = useState(false);
  useEffect(() => {
    if (!done || error) return;
    const timer = setTimeout(() => setGone(true), FADE);
    return () => clearTimeout(timer);
  }, [done, error]);
  if (!splash || gone) return null;
  return (
    // The window has no system frame: the splash screen moves it, and on a failure it offers the way out.
    <div className={cx('splash', done && !error && 'out')} role="status" aria-live="polite" aria-busy={!done && !error} data-tauri-drag-region>
      <div className="splash-in island nest">
        <span className={cx('splash-mark', !error && 'beat')}><Mark /></span>
        <b className="splash-name">{t('app.name')}</b>
        {missing ? (
          <Restore missing={missing} />
        ) : error ? (
          <div className="alert bad nest splash-err"><Icon name="alert" /><div className="grow"><b>{t('startup.failed')}</b><p>{error}</p>{shell && <div className="acts"><button type="button" className="btn btn-secondary btn-sm" onClick={() => void shell?.quit()}>{t('startup.quit')}</button></div>}</div></div>
        ) : (
          <div className="splash-progress">
            {progress ? (
              <div className="splash-bar is-known" role="progressbar" aria-label={t('startup.moving')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round((progress[0] / Math.max(progress[1], 1)) * 100)}>
                <span style={{ width: `${Math.min(100, (progress[0] / Math.max(progress[1], 1)) * 100)}%` }} />
              </div>
            ) : (
              <div className="splash-bar" role="progressbar" aria-valuetext={t(`startup.${stage}`)} aria-label={t('startup.label')}>
                <span />
              </div>
            )}
            <div className="row splash-line">
              <span className="trunc">{progress ? t('startup.movingOf', { done: fmtSize(progress[0]), total: fmtSize(progress[1]) }) : t(`startup.${stage}`)}</span>
            </div>
          </div>
        )}
      </div>
    </div>
  );
}

/** The chosen data folder is gone: find it again, or quit. Nothing is made in its place. */
function Restore({ missing }: { missing: string }) {
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  const restore = async () => {
    const folder = await pickFolder(t('data.pickAttach'));
    if (!folder) return;
    setBusy(true);
    setProblem(null);
    try {
      const check = await dataFolder.checkAttach(folder);
      if (check.problem) setProblem(problemText(check.problem));
      else await dataFolder.attach(folder);
    } catch (e) {
      setProblem(String(e));
    }
    setBusy(false);
  };
  return (
    <div className="alert warn nest splash-err">
      <Icon name="alert" />
      <div className="grow">
        <b>{t('startup.missing')}</b>
        <p>{t('startup.missingText')}</p>
        <p className="mono xs trunc">{missing}</p>
        {problem && <p className="xs" role="alert">{problem}</p>}
        <div className="acts">
          <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void restore()}>{busy && <span className="spin" />}{t('data.restore')}</button>
          {shell && <button type="button" className="btn btn-ghost btn-sm" onClick={() => void shell?.quit()}>{t('startup.quit')}</button>}
        </div>
      </div>
    </div>
  );
}
