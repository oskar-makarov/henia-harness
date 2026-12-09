import { useEffect, useRef, useState } from 'react';
import { useApp } from '../state/store';
import { usePreview } from '../lib/artifacts';
import { documentBlob, documentKind, documentText, downloadDocument, type DocumentRef } from '../lib/documents';
import { t } from '../i18n';
import { Frame } from './PreviewPane';
import { DocumentLinkContext, Markdown } from './Markdown';
import { CopyButton, IconButton } from './ui';
import '../styles/documents.css';
import { ZoomSurface } from './ZoomSurface';
import { FileEditor } from './FileEditor';
import { spaceClient } from '../lib/spaceClient';

/** The path of a document inside its Office project, as the bridge names it; null when it lies outside. */
function projectPath(ref: DocumentRef): string | null {
  const prefix = `${ref.root.replace(/\/+$/, '')}/`;
  if (!ref.path.startsWith(prefix)) return null;
  const parts: string[] = [];
  for (const part of ref.path.slice(prefix.length).split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') { if (!parts.pop()) return null; } else parts.push(part);
  }
  return parts.length ? parts.join('/') : null;
}

/** PDF выводится только в canvas. Действия, вложения и скрипты не исполняются. */
function PdfPage({ blob }: { blob: Blob }) {
  const canvas = useRef<HTMLCanvasElement>(null);
  const [selected, setSelected] = useState({ blob, page: 1 });
  const page = selected.blob === blob ? selected.page : 1;
  const [result, setResult] = useState<{ blob: Blob; page: number; pages: number; error?: string } | null>(null);
  const current = result?.blob === blob && result.page === page ? result : null;
  const busy = !current;
  const pages = current?.pages ?? 0;
  const error = current?.error;
  useEffect(() => {
    let live = true;
    let cleanup: (() => Promise<void>) | undefined;
    void (async () => {
      const pdfjs = await import('pdfjs-dist');
      const worker = await import('pdfjs-dist/build/pdf.worker.min.mjs?url');
      pdfjs.GlobalWorkerOptions.workerSrc = worker.default;
      const data = new Uint8Array(await blob.arrayBuffer());
      if (!live) return;
      const task = pdfjs.getDocument({ data });
      let destroyed: Promise<void> | undefined;
      let drawing: { cancel(): void } | undefined;
      cleanup = () => {
        drawing?.cancel();
        return destroyed ??= task.destroy();
      };
      try {
        const pdf = await task.promise;
        if (!live) return;
        const sheet = await pdf.getPage(page);
        if (!live || !canvas.current) return;
        const size = sheet.getViewport({ scale: 1 });
        const viewport = sheet.getViewport({ scale: Math.min(1.5, 2048 / Math.max(size.width, size.height)) });
        const target = canvas.current;
        target.width = Math.ceil(viewport.width);
        target.height = Math.ceil(viewport.height);
        const render = sheet.render({ canvas: target, viewport });
        drawing = render;
        await render.promise;
        drawing = undefined;
        if (live) setResult({ blob, page, pages: pdf.numPages });
      } finally { await cleanup(); }
    })().catch((e: unknown) => { if (live) setResult({ blob, page, pages: 0, error: String(e) }); });
    return () => { live = false; void cleanup?.().catch(() => {}); };
  }, [blob, page]);
  const move = (next: number) => setSelected({ blob, page: next });
  return <>
    <div className="rp-sum pv-bar">
      <IconButton small icon="left" label={t('preview.older')} disabled={page <= 1 || busy} onClick={() => move(page - 1)} />
      <span className="xs num" aria-live="polite">{t('documents.page', { n: page, count: pages || '?' })}</span>
      <IconButton small icon="right" label={t('preview.newer')} disabled={page >= pages || busy} onClick={() => move(page + 1)} />
    </div>
    {busy && <p className="doc-note" role="status">{t('palette.loading')}</p>}
    {error && <p className="doc-note del" role="alert">{t('preview.failed', { message: error })}</p>}
    <ZoomSurface className="doc-pdf"><canvas ref={canvas} hidden={busy || !!error} aria-label={t('documents.page', { n: page, count: pages || '?' })} /></ZoomSurface>
  </>;
}

export function DocumentPane({ document: ref }: { document: DocumentRef }) {
  return <DocumentView key={`${ref.sessionId}:${ref.path}`} document={ref} />;
}

function DocumentView({ document: ref }: { document: DocumentRef }) {
  const theme = useApp((s) => s.theme);
  const [loaded, setLoaded] = useState<{ ref: DocumentRef; retry: number; blob?: Blob; text?: string; error?: string } | null>(null);
  const [source, setSource] = useState(false);
  const [retry, setRetry] = useState(0);
  const current = loaded?.ref === ref && loaded.retry === retry ? loaded : null;
  const kind = documentKind(ref.path);
  const name = ref.path.split(/[\\/]/).pop() || 'document';
  const [editing, setEditing] = useState(false);
  const editPath = spaceClient ? projectPath(ref) : null;
  useEffect(() => {
    let live = true;
    const controller = new AbortController();
    void (async () => {
      const blob = await documentBlob(ref, controller.signal);
      if (!live) return;
      if (kind === 'unsupported' || kind === 'pdf') { setLoaded({ ref, retry, blob }); return; }
      try {
        if (blob.size > 2 * 1024 * 1024) throw new Error(t('documents.tooLarge'));
        const text = await documentText(blob);
        if (live) setLoaded({ ref, retry, blob, text });
      } catch (e) { if (live) setLoaded({ ref, retry, blob, error: String(e) }); }
    })().catch((e: unknown) => { if (live) setLoaded({ ref, retry, error: String(e) }); });
    return () => { live = false; controller.abort(); };
  }, [ref, kind, retry]);
  return <div className="pv doc-pane">
    <div className="rp-sum pv-bar">
      <b className="trunc grow" title={ref.path}>{name}</b>
      <IconButton small label={t('files.refresh')} icon="refresh" onClick={() => { setLoaded(null); setRetry((n) => n + 1); }} />
      <IconButton small label={t('common.close')} icon="x" onClick={() => usePreview.getState().showDocument(null)} />
    </div>
    <div className="rp-sum pv-bar">
      {current?.text !== undefined && kind !== 'text' && <div className="seg" role="group" aria-label={t('preview.mode')}>
        <button type="button" className={!source ? 'on' : ''} aria-pressed={!source} onClick={() => setSource(false)}>{t('preview.show')}</button>
        <button type="button" className={source ? 'on' : ''} aria-pressed={source} onClick={() => setSource(true)}>{t('preview.code')}</button>
      </div>}
      <span className="grow" />
      {editPath && current?.text !== undefined && <IconButton small label={t('files.edit')} icon="pencil" onClick={() => setEditing(true)} />}
      {current?.text !== undefined && <CopyButton text={current.text} label={t('preview.copy')} />}
      <IconButton small label={t('preview.save')} icon="down-to" disabled={!current?.blob} onClick={() => current?.blob && downloadDocument(current.blob, name)} />
    </div>
    {editing && editPath && <FileEditor key={editPath} root={ref.root} path={editPath} onClose={() => setEditing(false)} onSaved={() => { setLoaded(null); setRetry((n) => n + 1); }} />}
    {!editing && !current && <p className="doc-note" role="status"><span className="spin" />{t('palette.loading')}</p>}
    {!editing && current?.error && <p className="doc-note del" role="alert">{t('preview.failed', { message: current.error })}</p>}
    {!editing && current?.blob && kind === 'unsupported' && <p className="doc-note">{t('documents.unsupported')}</p>}
    {!editing && current?.blob && kind === 'pdf' && <PdfPage key={retry} blob={current.blob} />}
    {!editing && current?.text !== undefined && (source || kind === 'text' ? <ZoomSurface key={`text:${source}`}><pre className="pv-code sunk">{current.text}</pre></ZoomSurface>
      : kind === 'markdown' ? <ZoomSurface key="markdown" className="doc-markdown"><DocumentLinkContext.Provider value={ref}><Markdown text={current.text} preview={false} /></DocumentLinkContext.Provider></ZoomSurface>
      : (kind === 'html' || kind === 'svg') && <Frame key={`${retry}:${theme}`} theme={theme} version={{ id: ref.path, kind, source: current.text, at: 0 }} />)}
  </div>;
}
