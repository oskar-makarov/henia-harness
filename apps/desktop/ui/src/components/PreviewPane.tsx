// The Preview tab: an artifact from the replies, drawn in an isolated frame, with its
// versions, and copy, save and open in the browser.
import { useEffect, useMemo, useRef, useState } from 'react';
import { useActive, useApp } from '../state/store';
import { isDesktop } from '../transport';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { collectArtifacts, EXTENSIONS, usePreview, type Artifact, type ArtifactKind, type ArtifactVersion } from '../lib/artifacts';
import { openHtmlInBrowser, saveText } from '../lib/save';
import { Markdown } from './Markdown';
import { DocumentPane } from './DocumentPane';
import { ZoomSurface } from './ZoomSurface';
import { CopyButton, Icon, IconButton } from './ui';

const KIND: Record<ArtifactKind, Key> = { html: 'preview.kind.html', svg: 'preview.kind.svg', mermaid: 'preview.kind.mermaid', vega: 'preview.kind.vega', react: 'preview.kind.react', markdown: 'preview.kind.markdown', text: 'code.plain' };

/** Where the renderer page is: the shell's own scheme in the app, the dev server elsewhere. */
export function sandboxUrl(): string {
  if (!isDesktop || import.meta.env.DEV) return new URL('./sandbox.html', location.href).href;
  return /Windows/.test(navigator.userAgent) ? 'http://henia-artifact.localhost/sandbox.html' : 'henia-artifact://localhost/sandbox.html';
}

export const artifactName = (a: Artifact) => a.name || t(KIND[a.kind]);

/** In the browser too the artifact gets no network: its own scripts and styles, inline pictures. */
const OFFLINE = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; form-action 'none'">`;

/** A page that shows the artifact on its own, for the browser. */
export function standalone(v: ArtifactVersion, name: string): string {
  // The policy comes first, so it holds before anything of the artifact is read.
  if (v.kind === 'html') return `${OFFLINE}\n${v.source}`;
  const esc = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
  // As a picture, so scripts in the SVG do not run.
  if (v.kind === 'svg') return `<!doctype html>${OFFLINE}<meta charset="utf-8"><title>${esc(name)}</title><body style="margin:0;display:grid;place-items:center;min-height:100vh"><img alt="${esc(name)}" style="max-width:100%" src="data:image/svg+xml;charset=utf-8,${encodeURIComponent(v.source)}"></body>`;
  // Diagrams, charts and components need their libraries: the page shows the source.
  return `<!doctype html>${OFFLINE}<meta charset="utf-8"><title>${esc(name)}</title><pre style="padding:16px;white-space:pre-wrap">${esc(v.source)}</pre>`;
}

/** The frame. A new one for every version: an HTML page replaces the renderer inside. */
export function Frame({ version, theme }: { version: ArtifactVersion; theme: string }) {
  const frame = useRef<HTMLIFrameElement>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  useEffect(() => {
    const onMessage = (e: MessageEvent) => {
      if (e.source !== frame.current?.contentWindow) return;
      const m = e.data as { type?: string; message?: string };
      if (m?.type === 'ready') frame.current?.contentWindow?.postMessage({ type: 'render', kind: version.kind, source: version.source, theme }, '*');
      if (m?.type === 'rendered') setDone(true);
      if (m?.type === 'error') setError(String(m.message ?? ''));
    };
    addEventListener('message', onMessage);
    return () => removeEventListener('message', onMessage);
  }, [version, theme]);
  return (
    <div className="pv-stage sunk">
      {!done && !error && <div className="pv-wait xs t3" role="status"><span className="spin" />{t('preview.drawing')}</div>}
      {error && <div className="alert bad pv-err" role="alert"><Icon name="alert" size="sm" /><span>{t('preview.failed', { message: error })}</span></div>}
      <iframe ref={frame} className="pv-frame" title={t('preview.frame')} src={sandboxUrl()} sandbox="allow-scripts" referrerPolicy="no-referrer" />
    </div>
  );
}

export function PreviewPane() {
  const items = useActive((s) => s.items);
  const theme = useApp((s) => s.theme);
  const activeId = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const { key, version, show, document } = usePreview();
  const [code, setCode] = useState(false);
  const artifacts = useMemo(() => collectArtifacts(items ?? []), [items]);
  const artifact = artifacts.find((a) => a.key === key) ?? artifacts[artifacts.length - 1];

  if (document && document.sessionId === activeId) return <DocumentPane key={`${document.sessionId}:${document.path}`} document={document} />;

  if (!artifact) {
    return (
      <div className="rp-empty">
        <div className="empty nest">
          <span className="ic"><Icon name="eye" /></span>
          <b>{t('preview.empty')}</b>
          <p>{t('preview.emptyText')}</p>
        </div>
      </div>
    );
  }
  const count = artifact.versions.length;
  const index = version === null || artifact.key !== key ? count - 1 : Math.min(version, count - 1);
  const v = artifact.versions[index];
  const name = artifactName(artifact);
  const file = `${(artifact.name || artifact.kind).replace(/\.[a-z0-9]+$/i, '')}.${EXTENSIONS[v.kind]}`;

  return (
    <div className="pv">
      <div className="rp-sum pv-bar">
        <label className="pv-pick">
          <span className="sr-only">{t('preview.artifact')}</span>
          <select className="select-native" value={artifact.key} onChange={(e) => show(e.target.value)}>
            {artifacts.map((a) => <option key={a.key} value={a.key}>{artifactName(a)}</option>)}
          </select>
        </label>
        <span className="badge sq">{t(KIND[v.kind])}</span>
        <span className="grow" />
        <div className="pv-ver" role="group" aria-label={t('preview.versions')}>
          <IconButton small label={t('preview.older')} icon="left" disabled={index === 0} onClick={() => show(artifact.key, index - 1)} />
          <span className="xs num t2" aria-live="polite">{t('preview.version', { n: index + 1, count })}</span>
          <IconButton small label={t('preview.newer')} icon="right" disabled={index === count - 1} onClick={() => show(artifact.key, index + 1)} />
        </div>
      </div>
      <div className="rp-sum pv-bar">
        <div className="seg" role="group" aria-label={t('preview.mode')}>
          <button type="button" className={cx(!code && 'on')} aria-pressed={!code} onClick={() => setCode(false)}>{t('preview.show')}</button>
          <button type="button" className={cx(code && 'on')} aria-pressed={code} onClick={() => setCode(true)}>{t('preview.code')}</button>
        </div>
        <span className="grow" />
        <CopyButton text={v.source} label={t('preview.copy')} />
        <IconButton small label={t('preview.save')} icon="down-to" onClick={() => void saveText(file, v.source, 'text/plain').catch(fail)} />
        <IconButton small label={t('preview.browser')} icon="ext" onClick={() => void openHtmlInBrowser(`${name}.html`, standalone(v, name)).catch(fail)} />
      </div>
      {code || v.kind === 'text' ? <ZoomSurface key={`${v.id}:text`}><pre className="pv-code sunk">{v.source}</pre></ZoomSurface> : v.kind === 'markdown' ? <ZoomSurface key={`${v.id}:markdown`} className="doc-markdown"><Markdown text={v.source} preview={false} /></ZoomSurface> : <Frame key={`${v.id}:${theme}`} version={v} theme={theme} />}
    </div>
  );
}
