// The manual editor of an Office workspace file. The text goes only to the desktop shell and the
// bridge, never to the model or a log. `.env` style files show names with hidden values: a click on
// a row shows that value. Saving asks first and fails if the file changed on the server meanwhile.
import { useEffect, useMemo, useState } from 'react';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { editRead, editWrite } from '../lib/explorer';
import { isEnvFile, isStaleError, parseEnvLine } from '../lib/envFile';
import { Icon, IconButton } from './ui';

type Loaded = { text: string; hash: string; eol: string };
type Phase = { kind: 'loading' } | { kind: 'ready'; file: Loaded } | { kind: 'error'; error: string };

function EnvRows({ draft, onChange, readOnly }: { draft: string; onChange: (text: string) => void; readOnly: boolean }) {
  const [shown, setShown] = useState<Set<number>>(() => new Set());
  const lines = useMemo(() => draft.split('\n'), [draft]);
  const set = (i: number, value: string) => onChange(lines.map((l, k) => (k === i ? value : l)).join('\n'));
  const reveal = (i: number) => !readOnly && setShown((s) => new Set(s).add(i));
  const remove = (i: number) => { setShown(new Set()); onChange(lines.filter((_, k) => k !== i).join('\n')); };
  const add = () => {
    const at = lines.length > 0 && lines[lines.length - 1] === '' ? lines.length - 1 : lines.length;
    setShown((s) => new Set(s).add(at));
    onChange([...lines.slice(0, at), 'NEW_VARIABLE=', ...lines.slice(at)].join('\n'));
  };
  return (
    <div className="fx-env scroll">
      <p className="xs t3 fx-note fx-env-note"><Icon name="lock" size="xs" /><span>{t('files.secretsHidden')}</span></p>
      {lines.map((line, i) => {
        const parsed = parseEnvLine(line);
        const last = i === lines.length - 1;
        if (line === '' && last) return null;
        if (line === '') return <div key={i} className="fx-env-gap" />;
        if (shown.has(i) || !parsed) {
          return (
            <div key={i} className="fx-env-row">
              <input className="fx-env-in mono" value={line} readOnly={readOnly} spellCheck={false} autoComplete="off" aria-label={t('files.envLine')} onChange={(e) => set(i, e.target.value.replace(/[\r\n]/g, ''))} autoFocus={shown.has(i)} />
              {!readOnly && <IconButton small label={t('files.envRemove')} icon="trash" onClick={() => remove(i)} />}
            </div>
          );
        }
        return (
          <div key={i} className="fx-env-row">
            <button type="button" className="fx-env-key mono" aria-label={`${parsed.key}: ${t('files.envHidden')}`} onClick={() => reveal(i)}>
              <span className="trunc">{parsed.prefix}{parsed.key}=</span>
              {parsed.value.trim() !== '' && <span className="fx-env-dots" aria-hidden="true">••••••••</span>}
            </button>
            {!readOnly && <IconButton small label={t('files.envRemove')} icon="trash" onClick={() => remove(i)} />}
          </div>
        );
      })}
      {!readOnly && <button type="button" className="btn btn-ghost btn-sm fx-env-add" onClick={add}><Icon name="plus" size="xs" />{t('files.envAdd')}</button>}
      {shown.size > 0 && <button type="button" className="btn btn-ghost btn-sm" onClick={() => setShown(new Set())}><Icon name="eye" size="xs" />{t('files.envHide')}</button>}
    </div>
  );
}

export function FileEditor({ root, path, isNew, onClose, onSaved }: { root: string; path: string; isNew?: boolean; onClose: () => void; onSaved: () => void }) {
  const [phase, setPhase] = useState<Phase>({ kind: 'loading' });
  const [draft, setDraft] = useState('');
  const [ask, setAsk] = useState<'save' | 'discard' | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const [stale, setStale] = useState(false);
  const [round, setRound] = useState(0);
  const load = () => { setPhase({ kind: 'loading' }); setError(''); setStale(false); setAsk(null); setRound((n) => n + 1); };
  useEffect(() => {
    let live = true;
    editRead(root, path).then(
      (file) => { if (live) { setPhase({ kind: 'ready', file }); setDraft(file.text); } },
      (e: unknown) => { if (live) setPhase({ kind: 'error', error: String(e) }); },
    );
    return () => { live = false; };
  }, [root, path, round]);

  const file = phase.kind === 'ready' ? phase.file : null;
  const readOnly = !file || file.eol === 'mixed';
  const dirty = !!file && draft !== file.text;
  const name = path.split('/').pop() ?? path;
  const save = async () => {
    if (!file) return;
    setBusy(true); setError('');
    try {
      const result = await editWrite(root, path, draft, file.hash);
      setPhase({ kind: 'ready', file: { ...file, text: draft, hash: result.hash } });
      setAsk(null);
      onSaved();
    } catch (e) {
      setAsk(null);
      if (isStaleError(e)) setStale(true); else setError(String(e));
    }
    setBusy(false);
  };
  const close = () => (dirty ? setAsk('discard') : onClose());

  return (
    <div className="fx-view fx-edit">
      <div className="fx-view-h">
        <Icon name={isEnvFile(path) ? 'lock' : 'pencil'} size="sm" />
        <span className="mono trunc grow">{path}</span>
        {dirty && <span className="fx-dot warn-c" role="status" aria-label={t('files.unsaved')} data-tip={t('files.unsaved')} />}
        <button type="button" className="btn btn-primary btn-sm" disabled={!dirty || busy || readOnly || stale} onClick={() => setAsk('save')}>{t('files.save')}</button>
        <IconButton small label={t('common.close')} icon="x" onClick={close} />
      </div>
      {ask === 'save' && (
        <div className="fx-edit-ask" role="alertdialog" aria-label={t('files.saveAsk', { name })}>
          <span className="xs grow">{t('files.saveAsk', { name })}</span>
          <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void save()}>{busy && <span className="spin" />}{t('files.saveYes')}</button>
          <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => setAsk(null)}>{t('common.cancel')}</button>
        </div>
      )}
      {ask === 'discard' && (
        <div className="fx-edit-ask" role="alertdialog" aria-label={t('files.discardAsk')}>
          <span className="xs grow">{t('files.discardAsk')}</span>
          <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>{t('files.discard')}</button>
          <button type="button" className="btn btn-primary btn-sm" onClick={() => setAsk(null)}>{t('files.keepEditing')}</button>
        </div>
      )}
      {stale && (
        <div className="fx-edit-ask" role="alert">
          <span className="xs del grow">{t('files.changedOnServer')}</span>
          <button type="button" className="btn btn-secondary btn-sm" onClick={load}><Icon name="refresh" size="xs" />{t('files.reload')}</button>
        </div>
      )}
      {error && <p className="xs del fx-note" role="alert">{error}</p>}
      {phase.kind === 'loading' ? (
        <div className="skel w55" />
      ) : phase.kind === 'error' ? (
        <p className="xs del fx-note" role="alert">{phase.error}</p>
      ) : (
        <>
          {file?.eol === 'mixed' && <p className="xs t3 fx-note">{t('files.mixedEol')}</p>}
          {isNew && !dirty && <p className="xs t3 fx-note">{t('files.newEmpty')}</p>}
          {isEnvFile(path) ? (
            <EnvRows draft={draft} readOnly={readOnly} onChange={setDraft} />
          ) : (
            <textarea className={cx('fx-code fx-text scroll')} value={draft} readOnly={readOnly} spellCheck={false} aria-label={name} onChange={(e) => setDraft(e.target.value)} />
          )}
          <p className="xs t3 fx-note">{t('files.privateNote')}</p>
        </>
      )}
    </div>
  );
}
