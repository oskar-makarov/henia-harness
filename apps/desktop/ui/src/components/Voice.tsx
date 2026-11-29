// Dictation in the composer: the microphone button, the first-use dialog that downloads
// a speech model, and the voice settings.
import { useEffect, useState } from 'react';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { insertIntoComposer } from '../lib/composerBus';
import { cancelDownload, deleteModel, downloadModel, loadVoice, ready, saveVoice, toggleDictation, useVoice, voiceAvailable, type VoiceSettings } from '../lib/voice';
import { isMac } from './WindowControls';
import { Elapsed, Icon, Modal } from './ui';

const MODEL_TEXT: Record<string, { name: Key; note: Key }> = {
  base: { name: 'voice.model.base', note: 'voice.model.baseNote' },
  small: { name: 'voice.model.small', note: 'voice.model.smallNote' },
};

const mb = (bytes: number) => t('voice.mb', { n: Math.round(bytes / 1_000_000) });
export const dictationKey = () => t(isMac ? 'key.dictateMac' : 'key.dictate');

async function dictate() {
  const text = await toggleDictation();
  if (text) insertIntoComposer(text);
}

/** The microphone in the composer, in the desktop app only. Ctrl+Shift+Space (Cmd on macOS) does the same. */
export function MicButton() {
  return voiceAvailable ? <Mic /> : null;
}

function Mic() {
  const phase = useVoice((s) => s.phase);
  const level = useVoice((s) => s.level);
  const startedAt = useVoice((s) => s.startedAt);
  const error = useVoice((s) => s.error);
  const fail = useApp((s) => s.fail);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === 'Space') {
        e.preventDefault();
        void dictate();
      }
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, []);

  useEffect(() => {
    if (!error) return;
    fail(error === 'denied' ? t('voice.denied') : t('voice.failed', { message: error }));
    useVoice.setState({ error: null });
  }, [error, fail]);

  const label = phase === 'recording' ? t('voice.stop') : phase === 'transcribing' ? t('voice.transcribing') : t('voice.start', { key: dictationKey() });
  return (
    <>
      <button
        type="button"
        className={cx('btn btn-ghost btn-sm mic', phase !== 'idle' && 'on', phase === 'recording' && 'rec')}
        aria-label={label}
        aria-pressed={phase === 'recording'}
        data-tip={label}
        disabled={phase === 'transcribing'}
        style={{ '--level': level } as React.CSSProperties}
        onClick={() => void dictate()}
      >
        {phase === 'transcribing' ? <span className="spin" /> : <Icon name="mic" size="sm" />}
        {phase === 'recording' && <Elapsed since={startedAt} />}
      </button>
      {phase !== 'idle' && <span className="sr-only" role="status">{phase === 'recording' ? t('voice.listening') : t('voice.transcribing')}</span>}
      <VoiceSetup />
    </>
  );
}

/** Model choice with sizes, the download and its progress. */
function ModelPicker({ compact }: { compact?: boolean }) {
  const status = useVoice((s) => s.status);
  const progress = useVoice((s) => s.progress);
  if (!status) return <div className="skel w55" />;
  const choose = (model: string) => void saveVoice({ ...status.settings, engine: 'local', model });
  return (
    <div className="voice-models" role="radiogroup" aria-label={t('voice.modelChoice')}>
      {status.models.map((m) => {
        const text = MODEL_TEXT[m.id];
        const chosen = status.settings.model === m.id;
        const going = progress?.model === m.id ? progress : null;
        const share = going ? going.received / going.total : 0;
        return (
          <div key={m.id} className={cx('voice-model nest', chosen && 'on')}>
            <button type="button" role="radio" aria-checked={chosen} className="voice-model-pick" onClick={() => choose(m.id)}>
              <span className={cx('cb radio', chosen && 'on')} aria-hidden="true" />
              <span className="grow">
                <b>{text ? t(text.name) : m.id}</b> <span className="t3 num">{mb(m.size)}</span>
                {!compact && text && <small>{t(text.note)}</small>}
              </span>
              {m.installed && <span className="badge ok"><Icon name="check" />{t('voice.installed')}</span>}
            </button>
            {going && (
              <div className="voice-progress">
                <div className="bar" role="progressbar" aria-label={t('voice.downloading')} aria-valuemin={0} aria-valuemax={100} aria-valuenow={Math.round(share * 100)}>
                  <i style={{ width: `${share * 100}%` }} />
                </div>
                <span className="xs t3 num">{t('voice.progress', { got: mb(going.received), total: mb(going.total) })}</span>
                <button type="button" className="btn btn-ghost btn-sm" onClick={cancelDownload}>{t('voice.cancel')}</button>
              </div>
            )}
            {!going && !compact && m.installed && (
              <button type="button" className="btn btn-ghost btn-sm del voice-del" onClick={() => void deleteModel(m.id)}><Icon name="trash" size="sm" />{t('voice.delete')}</button>
            )}
          </div>
        );
      })}
    </div>
  );
}

/** The first dictation: what to download, how big it is, and the way to the API instead. */
function VoiceSetup() {
  const open = useVoice((s) => s.setup);
  const status = useVoice((s) => s.status);
  const progress = useVoice((s) => s.progress);
  const error = useVoice((s) => s.error);
  const setView = useApp((s) => s.setView);
  // The dialog closes on its own once the model is in.
  useEffect(() => {
    if (open && status && ready(status) && !progress) useVoice.setState({ setup: false });
  }, [open, status, progress]);
  if (!open || !status) return null;
  const close = () => useVoice.setState({ setup: false });
  const model = status.models.find((m) => m.id === status.settings.model);
  return (
    <Modal
      title={t('voice.setupTitle')}
      onClose={close}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => { close(); setView('general'); }}>{t('voice.useApi')}</button>
          <span className="grow" />
          <button type="button" className="btn btn-secondary btn-sm" onClick={close}>{t('voice.later')}</button>
          {status.local && (
            <button type="button" className="btn btn-primary btn-sm" disabled={!!progress || !model} onClick={() => model && void downloadModel(model.id)}>
              <Icon name="down-to" size="sm" />{model ? t('voice.download', { size: mb(model.size) }) : t('voice.downloadPick')}
            </button>
          )}
        </>
      }
    >
      <p>{status.local ? t('voice.setupText') : t('voice.setupNoLocal')}</p>
      {status.local && <ModelPicker />}
      {error && <div className="alert bad nest" role="alert"><Icon name="alert" /><span>{t('voice.failed', { message: error })}</span></div>}
      <p className="xs t3">{t('voice.setupPrivacy')}</p>
    </Modal>
  );
}

/** Settings, General: where speech is recognized, the model, the language and the API. */
export function VoiceSettingsGroup() {
  return voiceAvailable ? <VoiceSettingsBody /> : null;
}

function VoiceSettingsBody() {
  const status = useVoice((s) => s.status);
  const fail = useApp((s) => s.fail);
  const [key, setKey] = useState('');
  const [draft, setDraft] = useState<VoiceSettings | null>(null);
  useEffect(() => {
    void loadVoice().catch(() => undefined);
  }, []);
  if (!status) return null;
  const s = draft ?? status.settings;
  const save = (next: VoiceSettings, apiKey?: string | null) => {
    setDraft(null);
    void saveVoice(next, apiKey).catch(fail);
  };
  return (
    <>
      <div className="caps glist-h">{t('voice.title')}</div>
      <div className="glist nest voice-set">
        <div className="gi">
          <span className="tool-ic k-plum"><Icon name="mic" /></span>
          <span className="gi-t"><span>{t('voice.engine')}</span><small>{t('voice.engineNote', { key: dictationKey() })}</small></span>
          <div className="seg" role="group" aria-label={t('voice.engine')}>
            <button type="button" className={cx(s.engine === 'local' && 'on')} aria-pressed={s.engine === 'local'} disabled={!status.local} onClick={() => save({ ...s, engine: 'local' })}>{t('voice.local')}</button>
            <button type="button" className={cx(s.engine === 'api' && 'on')} aria-pressed={s.engine === 'api'} onClick={() => save({ ...s, engine: 'api' })}>{t('voice.api')}</button>
          </div>
        </div>
        {!status.local && <p className="xs t3 glist-note">{t('voice.setupNoLocal')}</p>}
        <div className="gi">
          <span className="tool-ic k-sky"><Icon name="globe" /></span>
          <span className="gi-t"><span>{t('voice.language')}</span><small>{t('voice.languageNote')}</small></span>
          <div className="seg" role="group" aria-label={t('voice.language')}>
            <button type="button" className={cx(s.language !== 'ui' && 'on')} aria-pressed={s.language !== 'ui'} onClick={() => save({ ...s, language: 'auto' })}>{t('voice.langAuto')}</button>
            <button type="button" className={cx(s.language === 'ui' && 'on')} aria-pressed={s.language === 'ui'} onClick={() => save({ ...s, language: 'ui' })}>{t('voice.langUi')}</button>
          </div>
        </div>
      </div>
      {s.engine === 'local' && status.local && <div className="voice-set-models"><ModelPicker /></div>}
      {s.engine === 'api' && (
        <div className="form voice-api">
          <div className="grid g2">
            <label className="field"><span className="label">{t('voice.apiUrl')}</span><input className="input mono" value={s.api_base_url} onChange={(e) => setDraft({ ...s, api_base_url: e.target.value })} /></label>
            <label className="field"><span className="label">{t('voice.apiModel')}</span><input className="input mono" value={s.api_model} onChange={(e) => setDraft({ ...s, api_model: e.target.value })} /></label>
          </div>
          <label className="field">
            <span className="label">{t('voice.apiKey')}</span>
            <input className="input mono" type="password" autoComplete="off" value={key} placeholder={status.api_key_set ? t('voice.apiKeyStored') : t('voice.apiKeyNone')} onChange={(e) => setKey(e.target.value)} />
          </label>
          <p className="xs t3">{t('voice.apiNote')}</p>
          <div className="row gap-1">
            <button type="button" className="btn btn-primary btn-sm" disabled={!draft && !key} onClick={() => { save(s, key || undefined); setKey(''); }}>{t('voice.save')}</button>
          </div>
        </div>
      )}
    </>
  );
}
