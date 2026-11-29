import { useEffect, useState, type MouseEvent } from 'react';
import { createPortal } from 'react-dom';
import type { ReviewComment } from '@protocol/ReviewComment';
import type { ReviewDraft } from '@protocol/ReviewDraft';
import type { ReviewScreen } from '@protocol/ReviewScreen';
import type { ReviewTarget } from '@protocol/ReviewTarget';
import { t } from '../i18n';
import { transport } from '../transport';
import { useImage } from '../lib/files';
import { Icon, IconButton } from './ui';

export function ReviewPanel({ sessionId, onClose, browser = false }: { sessionId: string; onClose: () => void; browser?: boolean }) {
  const [screen, setScreen] = useState<ReviewScreen | null>(null);
  const [draft, setDraft] = useState<ReviewDraft>({ comments: [] });
  const [point, setPoint] = useState<{ x: number; y: number; target: ReviewTarget | null } | null>(null);
  const [comment, setComment] = useState('');
  const [mode, setMode] = useState<'pin' | 'interact'>('pin');
  const [action, setAction] = useState<'click' | 'key' | 'scroll' | 'type'>('click');
  const [input, setInput] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(true);
  const image = useImage(screen?.frame_path ?? null);
  const pending = draft.comments.filter((c) => !c.submitted).length;

  const capture = async () => {
    setBusy(true); setError('');
    try {
      const r = await transport.request({ type: browser ? 'CaptureBrowserReview' : 'CaptureReview', session_id: sessionId });
      setDraft(r.draft); setScreen(r.capture); setPoint(null);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  useEffect(() => {
    let cancelled = false;
    void transport.request({ type: browser ? 'CaptureBrowserReview' : 'CaptureReview', session_id: sessionId }).then((r) => {
      if (!cancelled) { setDraft(r.draft); setScreen(r.capture); setPoint(null); }
    }).catch((e) => { if (!cancelled) setError(String(e)); })
      .finally(() => { if (!cancelled) setBusy(false); });
    return () => { cancelled = true; };
  }, [sessionId, browser]);

  const act = async (args: Record<string, unknown>) => {
    setBusy(true); setError('');
    try {
      const r = await transport.request({ type: 'ReviewAction', session_id: sessionId, action, args });
      setDraft(r.draft); setScreen(r.capture); setPoint(null);
    } catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };
  const clickShot = (event: MouseEvent<HTMLImageElement>) => {
    if (!screen || !image) return;
    const box = event.currentTarget.getBoundingClientRect();
    const x = (event.clientX - box.left) * screen.width / box.width;
    const y = (event.clientY - box.top) * screen.height / box.height;
    if (mode === 'interact') {
      if (action === 'click') void act({ x, y });
      else if (action === 'scroll') void act({ x, y, delta: Number(input) || 600 });
      return;
    }
    const target = screen.targets.filter((v) => v.rect && x >= v.rect.x && y >= v.rect.y && x <= v.rect.x + v.rect.width && y <= v.rect.y + v.rect.height)
      .sort((a, b) => (a.rect!.width * a.rect!.height) - (b.rect!.width * b.rect!.height))[0] ?? null;
    setPoint({ x, y, target });
  };
  const add = async () => {
    if (!screen || !point || !comment.trim()) return;
    const item: ReviewComment = {
      id: crypto.randomUUID(), frame_path: screen.frame_path, url: screen.url, title: screen.title,
      width: screen.width, height: screen.height, selector: point.target?.selector ?? null,
      rect: point.target?.rect ?? null, x: point.x, y: point.y, comment: comment.trim(), resolved: false, submitted: false,
    };
    try {
      const r = await transport.request({ type: 'AddReviewComment', session_id: sessionId, comment: item });
      setDraft(r.draft); setComment(''); setPoint(null);
    } catch (e) { setError(String(e)); }
  };
  const remove = async (id: string) => {
    try { setDraft((await transport.request({ type: 'RemoveReviewComment', session_id: sessionId, comment_id: id })).draft); }
    catch (e) { setError(String(e)); }
  };
  const resolve = async (item: ReviewComment) => {
    try { setDraft((await transport.request({ type: 'ResolveReviewComment', session_id: sessionId, comment_id: item.id, resolved: !item.resolved })).draft); }
    catch (e) { setError(String(e)); }
  };
  const submit = async () => {
    setBusy(true); setError('');
    try {
      await transport.request({ type: 'SubmitReview', session_id: sessionId });
      const latest = await transport.request({ type: browser ? 'CaptureBrowserReview' : 'CaptureReview', session_id: sessionId });
      setDraft(latest.draft); setScreen(latest.capture); setPoint(null);
    }
    catch (e) { setError(String(e)); }
    finally { setBusy(false); }
  };

  const panel = (
    <aside className={browser ? "bp-review nest" : "review-panel nest"} aria-label={t('review.panel')}>
      <header className="review-head"><b>{t('review.title')}</b><span className="grow" />
        <IconButton small label={t('review.refresh')} icon="refresh" disabled={busy} onClick={() => void capture()} />
        <IconButton small label={t('common.close')} icon="x" onClick={onClose} />
      </header>
      {!browser && <div className="review-modes">
        <button className={mode === 'pin' ? 'is-selected' : ''} onClick={() => setMode('pin')}>{t('review.pin')}</button>
        <button className={mode === 'interact' ? 'is-selected' : ''} onClick={() => setMode('interact')}>{t('review.interact')}</button>
        {mode === 'interact' && <select value={action} onChange={(e) => setAction(e.target.value as typeof action)} aria-label={t('review.action')}>
          <option value="click">{t('review.click')}</option><option value="key">{t('review.key')}</option><option value="scroll">{t('review.scroll')}</option><option value="type">{t('review.type')}</option>
        </select>}
      </div>}
      {browser && <p className="xs t3">Отметки относятся к зафиксированному кадру этой страницы. Обновите кадр, чтобы увидеть изменения.</p>}
      {screen ? <>
        <div className="review-screen">
          {image && <div className="review-image-wrap"><img src={image} alt={screen.title} onClick={clickShot} />
            {point && <i className="review-point" style={{ left: `${point.x / screen.width * 100}%`, top: `${point.y / screen.height * 100}%` }} />}
            {draft.comments.map((c, i) => c.frame_path === screen.frame_path ? <i key={c.id} className="review-marker" style={{ left: `${c.x / screen.width * 100}%`, top: `${c.y / screen.height * 100}%` }}>{i + 1}</i> : null)}
          </div>}
          <div className="xs t3 trunc">{screen.title} · {screen.url}</div>
        </div>
        {mode === 'interact' && action !== 'click' && <div className="review-action-row">
          <input value={input} onChange={(e) => setInput(e.target.value)} placeholder={t(action === 'key' ? 'review.keyPlaceholder' : action === 'scroll' ? 'review.scrollPlaceholder' : 'review.typePlaceholder')} />
          <button className="btn btn-primary btn-sm" disabled={busy || !input.trim()} onClick={() => void act(action === 'type' ? { text: input } : action === 'key' ? { key: input } : { delta: Number(input) || 600 })}>{t('review.go')}</button>
        </div>}
        {point && <div className="review-note">
          <div className="xs t3">{point.target?.selector ?? t('review.point', { x: Math.round(point.x), y: Math.round(point.y) })}</div>
          <textarea value={comment} onChange={(e) => setComment(e.target.value)} placeholder={t('review.comment')} rows={2} />
          <button className="btn btn-primary btn-sm" disabled={!comment.trim()} onClick={() => void add()}>{t('review.add')}</button>
        </div>}
      </> : <div className="review-empty">{t('review.noApp')}</div>}
      {error && <p className="review-error" role="alert">{error}</p>}
      <div className="review-list">
        {draft.comments.map((c, i) => <article key={c.id} className={c.resolved ? 'resolved' : ''}>
          <span className="review-number">{i + 1}</span><div className="grow"><b>{c.title}</b><p>{c.comment}</p><small>{c.submitted ? t('review.sent') : t('review.unsent')} · {c.selector ?? `${Math.round(c.x)}, ${Math.round(c.y)}`}</small></div>
          <IconButton small label={c.resolved ? t('review.reopen') : t('review.resolve')} icon={c.resolved ? 'undo' : 'check'} onClick={() => void resolve(c)} />
          <IconButton small label={t('review.remove')} icon="x" onClick={() => void remove(c.id)} />
        </article>)}
      </div>
      <footer className="review-foot"><span className="xs t3">{t('review.count', { count: draft.comments.length })}</span><span className="grow" />
        <button className="btn btn-primary btn-sm" disabled={busy || !pending} onClick={() => void submit()}><Icon name="send" size="sm" />{t('review.submit')}</button>
      </footer>
    </aside>
  );
  return browser ? panel : createPortal(panel, document.body);
}
