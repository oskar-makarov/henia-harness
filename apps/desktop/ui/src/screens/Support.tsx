// Support: a message to the Henia team with images. Open to everyone: it is a channel of
// its own, apart from usage data, and sends only when the user presses Send.
import { useEffect, useRef, useState, type DragEvent, type ReactNode } from 'react';
import type { SupportOutcome } from '@protocol/SupportOutcome';
import type { SupportDiagnosticsPreview } from '@protocol/SupportDiagnosticsPreview';
import { useSpaces } from '../state/spaces';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { shell } from '../lib/shell';
import {
  checkForm, imageProblem, outcomeField, outcomeText, recallContact, sendSupport, toBase64, prepareSupportDiagnostics,
  IMAGE_TYPES, SUPPORT_PRIVACY_URL, TERMS_URL, type Attached, type FormErrors, type SupportForm,
} from '../lib/support';
import { Icon, IconButton } from '../components/ui';
import { Page } from './Settings';

const openUrl = (url: string) => (shell ? void shell.openUrl(url) : void window.open(url, '_blank', 'noopener'));

function Link({ url, children }: { url: string; children: ReactNode }) {
  return <a href={url} className="lnk" onClick={(e) => { e.preventDefault(); e.stopPropagation(); openUrl(url); }}>{children}</a>;
}

let nextId = 0;

export function SupportDiagnostics({ spaces, disabled, onChange }: {
  spaces: { id: string; name: string }[]; disabled: boolean;
  onChange: (preview: SupportDiagnosticsPreview | null) => void;
}) {
  const [space, setSpace] = useState('');
  const [preview, setPreview] = useState<SupportDiagnosticsPreview | null>(null);
  const [checked, setChecked] = useState(false);
  const [preparing, setPreparing] = useState(false);
  const [failed, setFailed] = useState(false);
  const generation = useRef(0);
  useEffect(() => () => { generation.current++; }, []);
  useEffect(() => {
    if (!preview) return;
    const timer = setTimeout(() => {
      setChecked(false); setPreview(null); onChange(null); setFailed(true);
    }, Math.max(0, preview.expires_at - Date.now()));
    return () => clearTimeout(timer);
  }, [preview, onChange]);
  const prepare = async () => {
    const current = ++generation.current;
    setChecked(false); setPreview(null); onChange(null); setFailed(false); setPreparing(true);
    try {
      const result = await prepareSupportDiagnostics(space || null);
      if (current === generation.current) {
        if (result.expires_at <= Date.now()) setFailed(true);
        else setPreview(result);
      }
    } catch { if (current === generation.current) setFailed(true); }
    finally { if (current === generation.current) setPreparing(false); }
  };
  return <fieldset className="nest stack" disabled={disabled}>
    <legend>{t('support.diagnostics')}</legend>
    <p className="xs t2">{t('support.diagnosticsHint')}</p>
    <label className="field"><span className="label">{t('support.diagnosticsOffice')}</span>
      <select className="select" value={space} onChange={e => {
        generation.current++; setSpace(e.target.value); setPreview(null); setChecked(false);
        setPreparing(false); setFailed(false); onChange(null);
      }}><option value="">{t('support.diagnosticsDesktop')}</option>{spaces.map(s => <option key={s.id} value={s.id}>{s.name}</option>)}</select>
    </label>
    <button type="button" className="btn btn-secondary" disabled={preparing} onClick={() => void prepare()}>{t(preparing ? 'support.diagnosticsPreparing' : 'support.diagnosticsPrepare')}</button>
    {failed && <p role="status" className="xs t2">{t('support.diagnosticsUnavailable')}</p>}
    {preview && <div className="stack">
      <ul>{preview.sources.map(source => <li key={source.kind}>{t(source.kind === 'desktop' ? 'support.diagnosticsDesktop' : 'support.diagnosticsOffice')}: {t(`support.diagnosticsStatus.${source.status}`)} ({source.records}){source.version ? `, ${source.version}` : ''}</li>)}</ul>
      <p className="xs">{t('support.diagnosticsSize', { bytes: preview.bytes, expires: new Date(preview.expires_at).toLocaleTimeString() })}</p>
      <p className="xs mono" style={{ overflowWrap: 'anywhere' }}>{t('support.diagnosticsSha')}: {preview.sha256}</p>
      <label className="row gap-2"><input type="checkbox" className="cb-native" checked={checked} onChange={e => {
        const yes = e.target.checked && preview.expires_at > Date.now();
        setChecked(yes); onChange(yes ? preview : null);
      }} />{t('support.diagnosticsConsent')}</label>
    </div>}
  </fieldset>;
}

function Form() {
  const spaces = useSpaces(s => s.profiles);
  const [diagnostics, setDiagnostics] = useState<SupportDiagnosticsPreview | null>(null);
  const [diagnosticsReset, setDiagnosticsReset] = useState(0);
  const [form, setForm] = useState<SupportForm>(() => ({ ...recallContact(), message: '', accepted: false }));
  const [images, setImages] = useState<Attached[]>([]);
  const [tried, setTried] = useState(false);
  const [imageError, setImageError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<SupportOutcome | null>(null);
  const [dragging, setDragging] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const list = useRef(images);
  useEffect(() => {
    list.current = images;
  }, [images]);

  // Previews are freed with the screen.
  useEffect(() => () => list.current.forEach((i) => URL.revokeObjectURL(i.preview)), []);

  const add = async (files: File[]) => {
    let count = list.current.length;
    const added: Attached[] = [];
    let problem: string | null = null;
    for (const file of files) {
      const key = imageProblem(file, count);
      if (key) {
        problem = t(key, { name: file.name || 'image' });
        if (key === 'support.err.imageCount') break;
        continue;
      }
      const data = toBase64(new Uint8Array(await file.arrayBuffer()));
      added.push({ id: `img-${nextId++}`, name: file.name || `image-${count + 1}.png`, type: file.type, size: file.size, data, preview: URL.createObjectURL(file) });
      count++;
    }
    setImageError(problem);
    if (added.length) setImages((old) => [...old, ...added]);
  };

  // Ctrl+V anywhere on the screen adds images from the clipboard.
  useEffect(() => {
    const paste = (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.files ?? []).filter((f) => f.type.startsWith('image/'));
      if (!files.length) return;
      e.preventDefault();
      void add(files);
    };
    document.addEventListener('paste', paste);
    return () => document.removeEventListener('paste', paste);
  }, []);

  const remove = (id: string) => {
    const gone = images.find((i) => i.id === id);
    if (gone) URL.revokeObjectURL(gone.preview);
    setImages(images.filter((i) => i.id !== id));
    setImageError(null);
  };

  const errors: FormErrors = tried ? checkForm(form) : {};
  const marked = outcome ? outcomeField(outcome) : null;
  const set = (patch: Partial<SupportForm>) => {
    setForm({ ...form, ...patch });
    if (outcome?.result !== 'sent') setOutcome(null);
  };

  const submit = async () => {
    setTried(true);
    if (Object.keys(checkForm(form)).length) return;
    setBusy(true);
    setOutcome(null);
    try {
      const result = await sendSupport(form, images, diagnostics);
      setOutcome(result);
      if (result.result === 'sent') {
        images.forEach((i) => URL.revokeObjectURL(i.preview));
        setImages([]);
        setForm({ ...form, message: '', accepted: false });
        setTried(false);
        setDiagnostics(null);
        setDiagnosticsReset(value => value + 1);
      }
    } catch {
      setOutcome({ result: 'unreachable' });
    }
    setBusy(false);
  };

  const drop = (e: DragEvent) => {
    e.preventDefault();
    setDragging(false);
    void add(Array.from(e.dataTransfer.files));
  };

  if (outcome?.result === 'sent') {
    return (
      <div className="stack support-done">
        <div className="alert ok nest"><Icon name="check" /><div className="grow"><b>{t('support.sent')}</b><p>{t('support.sentText', { id: outcome.id, email: form.email.trim() })}</p></div></div>
        <div><button type="button" className="btn btn-secondary" onClick={() => setOutcome(null)}><Icon name="plus" size="sm" />{t('support.another')}</button></div>
      </div>
    );
  }

  const failure = outcome ? outcomeText(outcome) : null;
  const hint = (field: keyof FormErrors) => errors[field] && <span className="hint err" id={`support-${field}-err`}>{t(errors[field])}</span>;
  return (
    <form
      className={cx('stack support-form', dragging && 'is-drag')}
      noValidate
      onSubmit={(e) => { e.preventDefault(); void submit(); }}
      onDragOver={(e) => { if (e.dataTransfer.types.includes('Files')) { e.preventDefault(); setDragging(true); } }}
      onDragLeave={(e) => { if (e.currentTarget === e.target) setDragging(false); }}
      onDrop={drop}
    >
      <div className="support-pair">
        <label className="field"><span className="label">{t('support.name')}</span>
          <input id="support-name" className={cx('input', (errors.name || marked === 'name') && 'is-error')} autoComplete="name" maxLength={200} value={form.name} aria-invalid={!!errors.name} aria-describedby={errors.name ? 'support-name-err' : undefined} onChange={(e) => set({ name: e.target.value })} />
          {hint('name')}
        </label>
        <label className="field"><span className="label">{t('support.email')}</span>
          <input id="support-email" type="email" className={cx('input', (errors.email || marked === 'email') && 'is-error')} autoComplete="email" value={form.email} aria-invalid={!!errors.email} aria-describedby={errors.email ? 'support-email-err' : undefined} onChange={(e) => set({ email: e.target.value })} />
          {hint('email')}
        </label>
      </div>
      <label className="field"><span className="label">{t('support.message')}</span>
        <textarea id="support-message" className={cx('input support-text', (errors.message || marked === 'message') && 'is-error')} rows={8} value={form.message} placeholder={t('support.messageHint')} aria-invalid={!!errors.message} onChange={(e) => set({ message: e.target.value })} />
        {hint('message')}
      </label>

      <div className="field">
        <span className="label">{t('support.images')}</span>
        <div className={cx('support-drop nest', (imageError || marked === 'image') && 'is-error')}>
          {images.length > 0 && (
            <div className="support-thumbs">
              {images.map((i) => (
                <figure key={i.id} className="support-thumb">
                  <img src={i.preview} alt={i.name} />
                  <figcaption className="xs trunc">{i.name}</figcaption>
                  <span className="support-thumb-x"><IconButton small kind="secondary" icon="x" label={t('support.removeImage', { name: i.name })} onClick={() => remove(i.id)} /></span>
                </figure>
              ))}
            </div>
          )}
          <div className="row gap-2 support-drop-row">
            <button type="button" className="btn btn-secondary btn-sm" disabled={images.length >= 5} onClick={() => picker.current?.click()}><Icon name="plus" size="sm" />{t('support.attach')}</button>
            <span className="xs t3">{dragging ? t('support.drop') : t('support.imagesHint')}</span>
          </div>
          <input ref={picker} type="file" hidden multiple accept={IMAGE_TYPES.join(',')} onChange={(e) => { void add(Array.from(e.target.files ?? [])); e.target.value = ''; }} />
        </div>
        {imageError && <span className="hint err">{imageError}</span>}
      </div>

      <div className="field">
        <SupportDiagnostics key={diagnosticsReset} spaces={spaces} disabled={busy} onChange={setDiagnostics} />
        <label className="support-accept">
          <input id="support-terms" type="checkbox" className="cb-native" checked={form.accepted} aria-invalid={!!errors.terms} onChange={(e) => set({ accepted: e.target.checked })} />
          <span>{t('support.acceptStart')} <Link url={TERMS_URL}>{t('support.terms')}</Link> {t('support.and')} <Link url={SUPPORT_PRIVACY_URL}>{t('support.privacy')}</Link></span>
        </label>
        {hint('terms')}
      </div>

      {failure && <div className="alert bad nest support-failure"><Icon name="alert" /><div className="grow"><b>{t(failure.key, failure.params)}</b></div></div>}

      <div className="row gap-2 support-foot">
        <button type="submit" className="btn btn-primary" disabled={busy}>{busy ? <span className="spin" /> : <Icon name="mail" size="sm" />}{t(busy ? 'support.sending' : 'support.send')}</button>
        <span className="xs t3">{t('support.kept')}</span>
      </div>
    </form>
  );
}

export function Support() {
  return (
    <Page title="settings.support" note="support.note">
      <div className="stack support-page">
        <p className="xs t2 support-separate"><Icon name="shield" size="sm" />{t('support.separate')}</p>
        <Form />
      </div>
    </Page>
  );
}
