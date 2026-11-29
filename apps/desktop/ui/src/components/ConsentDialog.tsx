// The question about usage data as a dialog, for Settings, Privacy and for Support: the same
// words as the first run, the full list, and the opt-in summary of past usage with the
// exact body it would send.
import { useEffect, useState } from 'react';
import { t } from '../i18n';
import { usePrivacy } from '../lib/privacy';
import { CollectedList } from './Collected';
import { Icon, Modal } from './ui';

/** The summary as it would go out, readable; empty days say so in words. */
function PastPreview() {
  const past = usePrivacy((s) => s.past);
  useEffect(() => {
    void usePrivacy.getState().loadPast();
  }, []);
  if (past === null) return <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>;
  let pretty = past;
  let empty = false;
  try {
    const body = JSON.parse(past) as { days?: unknown[] };
    pretty = JSON.stringify(body, null, 2);
    empty = !body.days?.length;
  } catch {
    // Shown as it came.
  }
  return (
    <div className="stack consent-past-body">
      {empty && <p className="xs t3">{t('consent.pastEmpty')}</p>}
      <pre className="raw col-json scroll">{pretty}</pre>
    </div>
  );
}

/** `onDone(true)` once the yes is saved; `onDone(false)` when closed without one. */
export function ConsentDialog({ onDone }: { onDone: (agreed: boolean) => void }) {
  const schema = usePrivacy((s) => s.schema);
  const [past, setPast] = useState(false);
  const [list, setList] = useState(false);
  const [preview, setPreview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState<string | null>(null);
  useEffect(() => {
    void usePrivacy.getState().loadSchema();
  }, []);
  const agree = async () => {
    setBusy(true);
    setFailed(null);
    try {
      await usePrivacy.getState().agree(past);
      onDone(true);
    } catch (e) {
      setFailed(t('consent.failed', { message: e instanceof Error ? e.message : String(e) }));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={t('consent.title')}
      onClose={() => onDone(false)}
      footer={
        <>
          <button type="button" className="btn btn-secondary" disabled={busy} onClick={() => onDone(false)}>{t('consent.no')}</button>
          <button type="button" className="btn btn-primary consent-agree" disabled={busy} onClick={() => void agree()}>{busy && <span className="spin" />}{t('consent.yes')}</button>
        </>
      }
    >
      <div className="stack consent-dialog">
        <p className="t2">{t('consent.text')}</p>
        <button type="button" className="btn btn-ghost btn-sm consent-see" aria-expanded={list} onClick={() => setList(!list)}><Icon name={list ? 'up' : 'down'} size="sm" />{t(list ? 'consent.hide' : 'consent.see')}</button>
        {list && (schema ? <div className="consent-list scroll consent-dialog-list"><CollectedList schema={schema} /></div> : <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>)}
        <label className="consent-past">
          <input type="checkbox" className="cb-native" checked={past} onChange={(e) => setPast(e.target.checked)} />
          <span className="gi-t"><span>{t('consent.past')}</span><small>{t('consent.pastNote')}</small></span>
        </label>
        <button type="button" className="btn btn-ghost btn-sm consent-past-see" aria-expanded={preview} onClick={() => setPreview(!preview)}><Icon name={preview ? 'up' : 'eye'} size="sm" />{t(preview ? 'consent.pastHide' : 'consent.pastSee')}</button>
        {preview && <PastPreview />}
        {failed && <div className="alert bad"><Icon name="alert" /><div className="grow"><b>{failed}</b></div></div>}
        <p className="xs t3 row gap-1"><Icon name="sliders" size="sm" />{t('consent.later')}</p>
      </div>
    </Modal>
  );
}
