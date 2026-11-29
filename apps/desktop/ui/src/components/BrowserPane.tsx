// The Browser tab: the page the agent works in, live. The user can take the wheel: then
// clicks, scrolling and typing on the frame go to the page.
import { useCallback, useEffect, useRef, useState, type KeyboardEvent, type MouseEvent, type WheelEvent } from 'react';
import type { BrowserStatus } from '@protocol/BrowserStatus';
import type { BrowserSite } from '@protocol/BrowserSite';
import type { BrowserInput } from '@protocol/BrowserInput';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { frameUrl } from '../lib/files';
import { Icon, IconButton } from './ui';
import { ReviewPanel } from './ReviewPanel';
import { browserPoint, browserViewport } from '../lib/browserViewport';

type Frame = { url: string; width: number; height: number };

/** Keys that are not text go as key presses. */
const KEYS = new Set(['Enter', 'Backspace', 'Tab', 'Escape', 'Delete', 'ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight', 'Home', 'End', 'PageUp', 'PageDown']);

export function BrowserPane({ expanded, onExpand }: { expanded: boolean; onExpand: () => void }) {
  const fail = useApp((s) => s.fail);
  const sessionId = useApp((s) => s.activeId);
  const [review, setReview] = useState(false);
  const [fit, setFit] = useState(true);
  const [size, setSize] = useState({ width: 1280, height: 800 });
  const stage = useRef<HTMLDivElement>(null);
  const [status, setStatus] = useState<BrowserStatus | null>(null);
  const [frame, setFrame] = useState<Frame | null>(null);
  const [sites, setSites] = useState<BrowserSite[]>([]);
  const [busy, setBusy] = useState(false);
  const [address, setAddress] = useState<string | null>(null);
  const img = useRef<HTMLImageElement>(null);

  useEffect(() => {
    if (!status?.running || review || !stage.current) return;
    const element = stage.current;
    let timer: ReturnType<typeof setTimeout>;
    let cancelled = false;
    let pending = false;
    let last = '';
    const resize = async () => {
      if (cancelled || pending) return;
      const next = fit ? browserViewport(element.clientWidth, element.clientHeight) : size;
      const key = JSON.stringify(next);
      if (next.width < 1 || next.height < 1 || key === last) return;
      pending = true;
      try {
        await transport.request({ type: 'SetBrowserViewport', ...next });
        last = key;
      } catch (error) { if (!cancelled) fail(error); }
      finally { pending = false; }
      if (!cancelled && last === key) timer = setTimeout(() => void resize(), 150);
    };
    const observer = new ResizeObserver(() => {
      clearTimeout(timer);
      timer = setTimeout(() => void resize(), 150);
    });
    observer.observe(element);
    void resize();
    return () => { cancelled = true; clearTimeout(timer); observer.disconnect(); };
  }, [status?.running, fit, size, review, fail]);

  const loadSites = useCallback(() => {
    transport.request({ type: 'ListBrowserSites' }).then((r) => setSites(r.sites), () => undefined);
  }, []);
  useEffect(() => {
    transport.request({ type: 'GetBrowser' }).then((r) => setStatus(r.browser), () => undefined);
    loadSites();
    return transport.subscribe((_, e) => {
      if (e.type === 'BrowserUpdated') { setStatus(e.browser); if (!e.browser.running) { setFrame(null); setReview(false); } }
      if (e.type === 'BrowserFrame') setFrame({ url: frameUrl(e.frame), width: e.width, height: e.height });
    });
  }, [loadSites]);

  const run = async (cmd: 'StartBrowser' | 'StopBrowser' | 'DownloadBrowser') => {
    setBusy(true);
    try {
      const r = await transport.request({ type: cmd });
      setStatus(r.browser);
      if (cmd === 'StopBrowser') { setFrame(null); setReview(false); }
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  const send = (input: BrowserInput) => transport.request({ type: 'BrowserInput', input }).then((r) => setStatus(r.browser), fail);
  const human = status?.control === 'human';

  /** A point on the shown frame in page pixels. */
  const at = (e: MouseEvent | WheelEvent) => {
    const r = img.current!.getBoundingClientRect();
    const w = frame?.width || img.current!.naturalWidth;
    const h = frame?.height || img.current!.naturalHeight;
    return browserPoint(e.clientX, e.clientY, r, w, h);
  };
  const onKey = (e: KeyboardEvent) => {
    if (!human || e.nativeEvent.isComposing || e.ctrlKey || e.metaKey || e.altKey) return;
    if (e.key.length === 1) void send({ type: 'text', text: e.key });
    else if (KEYS.has(e.key)) void send({ type: 'key', key: e.key });
    else return;
    e.preventDefault();
  };

  if (!status) return <div className="rp-empty"><span className="spin" /></div>;
  if (!status.executable) {
    return (
      <div className="rp-empty"><div className="empty nest">
        <span className="ic"><Icon name="globe" /></span>
        <b>{t('browser.none')}</b>
        <p>{t('browser.noneText')}</p>
        <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => void run('DownloadBrowser')}>{busy && <span className="spin" />}{t('browser.download')}</button>
      </div></div>
    );
  }
  if (!status.running) {
    return (
      <div className="rp-empty"><div className="empty nest">
        <span className="ic"><Icon name="globe" /></span>
        <b>{t('browser.off')}</b>
        <p>{t('browser.offText')}</p>
        <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => void run('StartBrowser')}>{busy && <span className="spin" />}{t('browser.start')}</button>
        <p className="xs t3 mono trunc">{status.executable}</p>
      </div></div>
    );
  }

  return (
    <div className="bp">
      <div className="bp-bar">
        <IconButton small label={t('browser.back')} icon="left" disabled={!human} onClick={() => void send({ type: 'back' })} />
        <IconButton small label={t('browser.reload')} icon="refresh" disabled={!human} onClick={() => void send({ type: 'reload' })} />
        <input
          className="input mono bp-url"
          value={address ?? status.url ?? ''}
          readOnly={!human}
          aria-label={t('browser.address')}
          onChange={(e) => setAddress(e.target.value)}
          onBlur={() => setAddress(null)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && address?.trim()) {
              void send({ type: 'navigate', url: address.trim() });
              setAddress(null);
            }
          }}
        />
        <button type="button" className="btn btn-ghost btn-sm" aria-pressed={expanded} onClick={onExpand}>{t(expanded ? 'browser.collapse' : 'browser.expand')}</button>
        <IconButton small label={t('browser.stop')} icon="stop" onClick={() => void run('StopBrowser')} />
      </div>
      <div className="bp-tools">
      <div className="seg bp-ctl" role="group" aria-label={t('browser.control')}>
        <button type="button" className={cx(!human && 'on')} aria-pressed={!human} onClick={() => { setReview(false); void transport.request({ type: 'SetBrowserControl', control: 'agent' }).then((r) => setStatus(r.browser), fail); }}><Icon name="node" size="sm" />{t('browser.agent')}</button>
        <button type="button" className={cx(human && 'on')} aria-pressed={human} onClick={() => void transport.request({ type: 'SetBrowserControl', control: 'human' }).then((r) => setStatus(r.browser), fail)}><Icon name="pick" size="sm" />{t('browser.you')}</button>
      </div>
      <button type="button" className="btn btn-secondary btn-sm" disabled={!sessionId} aria-pressed={review} onClick={() => {
        if (review) { setReview(false); return; }
        void transport.request({ type: 'SetBrowserControl', control: 'human' }).then((r) => { setStatus(r.browser); setReview(true); }, fail);
      }}>{t('browser.comments')}</button>
      </div>
      <div className="bp-size">
        <label><input type="checkbox" checked={fit} disabled={review} onChange={(e) => setFit(e.target.checked)} />{t('browser.fit')}</label>
        {(['width', 'height'] as const).map((axis) => <label key={axis}>{t(axis === 'width' ? 'browser.width' : 'browser.height')}<input className="input" type="number" min={1} max={axis === 'width' ? 3840 : 2160} step={1} value={size[axis]} disabled={fit || review} onChange={(e) => setSize({ ...size, [axis]: browserViewport(axis === 'width' ? Number(e.target.value) : size.width, axis === 'height' ? Number(e.target.value) : size.height)[axis] })} /></label>)}
      </div>
      <p className="xs t3">{t(human ? 'browser.youNote' : 'browser.agentNote')}{frame && !review && <span className="mono"> ({frame.width} x {frame.height})</span>}</p>
      <div className="bp-stage" ref={stage}>
      {review && sessionId ? <ReviewPanel key={sessionId} browser sessionId={sessionId} onClose={() => setReview(false)} /> : <>
      {frame ? (
        <img
          ref={img}
          className={cx('bp-frame', human && 'live')}
          style={{ width: frame.width, height: 'auto', maxWidth: fit ? '100%' : 'none' }}
          src={frame.url}
          alt={t('browser.frame', { url: status.url ?? '' })}
          tabIndex={human ? 0 : -1}
          draggable={false}
          onClick={(e) => human && void send({ type: 'click', ...at(e) })}
          onWheel={(e) => human && void send({ type: 'scroll', ...at(e), delta_y: e.deltaY * (e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? frame.height : 1) })}
          onKeyDown={onKey}
          onCompositionEnd={(e) => { if (human && e.data) void send({ type: 'text', text: e.data }); }}
          onPaste={(e) => { if (human) { const text = e.clipboardData.getData('text/plain'); if (text) { e.preventDefault(); void send({ type: 'text', text }); } } }}
        />
      ) : (
        <div className="bp-frame skel" />
      )}
      </>}
      </div>
      {sites.length > 0 && (
        <>
          <details><summary className="caps glist-h">{t('browser.sites')}</summary>
          <div className="glist nest">
            {sites.map((s) => (
              <div key={s.origin} className="gi">
                <span className={cx('tool-ic', s.allowed ? 'k-moss' : 'k-clay')}><Icon name={s.allowed ? 'check' : 'x'} /></span>
                <span className="gi-t"><span className="mono trunc">{s.origin}</span><small>{t(s.allowed ? 'browser.allowed' : 'browser.blocked')}</small></span>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => void transport.request({ type: 'ForgetBrowserSite', origin: s.origin }).then(loadSites, fail)}>{t('browser.forget')}</button>
              </div>
            ))}
          </div>
          <p className="xs t3 glist-note">{t('browser.sitesNote')}</p></details>
        </>
      )}
    </div>
  );
}
