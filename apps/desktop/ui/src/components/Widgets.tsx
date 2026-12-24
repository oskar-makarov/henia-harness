// Result widgets in the feed: generated images in a grid with a full screen viewer, shots
// of a browser page or of the screen with the point the agent clicked, the app the agent
// builds as it saw it, and its layout check with each problem outlined on the shot.
import { useCallback, useEffect, useMemo, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { GeneratedImage } from '@protocol/GeneratedImage';
import type { GeneratedVideo } from '@protocol/GeneratedVideo';
import type { UiFinding } from '@protocol/UiFinding';
import type { ToolResult } from '../protocol/types';
import { t } from '../i18n';
import { cx, fmtCost, fmtDuration } from '../lib/format';
import { copyImage, useImage, useNearViewport } from '../lib/files';
import { useVideo } from '../lib/media';
import { galleryIndex, sessionGallery, type Shot } from '../lib/gallery';
import { useActive, useApp } from '../state/store';
import { targetIcon, targetLabel } from '../lib/appTarget';
import { CopyButton, Icon, IconButton } from './ui';
import { ZoomSurface } from './ZoomSurface';
import { ImageZoomSurface } from './ImageZoomSurface';

const fileName = (path: string) => path.split(/[\\/]/).pop() ?? path;

export function VideoCard({ video, sessionId }: { video: GeneratedVideo; sessionId: string }) {
  const [load, setLoad] = useState(false);
  return <div className="widget nest video-card">
    <div className="widget-h"><b className="grow trunc">{fileName(video.path)}</b><CopyButton text={video.path} label={t('widget.copyPath')} />{load && <IconButton small label={t('common.close')} icon="x" onClick={() => setLoad(false)} />}</div>
    {load ? <LoadedVideo key={`${sessionId}:${video.path}`} video={video} sessionId={sessionId} /> : <button className="btn" type="button" onClick={() => setLoad(true)}>{t('media.load')}</button>}
  </div>;
}

function LoadedVideo({ video, sessionId }: { video: GeneratedVideo; sessionId: string }) {
  const [failed, setFailed] = useState(false);
  const media = useVideo(video.path, sessionId, true);
  return <>
    {!media.url && !media.error && <span role="status">{t('media.loading')}</span>}
    {media.url && <ZoomSurface key={`${sessionId}:${video.path}`} className="video-zoom"><video controls playsInline preload="metadata" src={media.url} onError={() => setFailed(true)} /></ZoomSurface>}
    {(media.error || failed) && <p role="alert">{t(media.error ? 'media.readFailed' : 'media.playFailed')}{media.error && <><br /><small>{media.error}</small></>}</p>}
  </>;
}

/** The box each picture took once shown, by path. A picture far off screen gives its data
 *  back and shows a placeholder; the placeholder keeps exactly this box, so the feed does not
 *  jump while it scrolls. Kept across remounts: the feed rebuilds rows when history pages in. */
const shownBoxes = new Map<string, { width: number; ratio: number }>();

/** One picture: loading, shown, or its file name when it cannot be read here. */
export function Picture({ path, alt, className, foreground = false, ratio }: { path: string; alt: string; className?: string; foreground?: boolean; ratio?: number }) {
  const sessionId = useApp((s) => s.activeId);
  const { observe, visible } = useNearViewport(foreground);
  const url = useImage(path, sessionId, { enabled: visible, priority: foreground });
  const box = shownBoxes.get(path);
  // Before the first showing, the size the result reported is the best guess.
  const reserve = box ? { width: `${box.width}px`, maxWidth: '100%', height: 'auto', minHeight: 0, aspectRatio: box.ratio }
    : ratio ? { height: 'auto', minHeight: 0, aspectRatio: ratio } : undefined;
  if (url === undefined) return <span ref={observe} style={reserve} className={cx('pic skel', className)} />;
  if (url === null) return <span ref={observe} className={cx('pic pic-none', className)}><Icon name="image" /><span className="xs t3 trunc">{fileName(path)}</span></span>;
  return <img ref={observe} className={cx('pic', className)} src={url} alt={alt} draggable={false} loading="lazy" decoding="async" onLoad={(e) => {
    const r = e.currentTarget.getBoundingClientRect();
    if (r.width && r.height) shownBoxes.set(path, { width: r.width, ratio: r.width / r.height });
  }} />;
}

/** Copies the picture itself, ready to paste into a chat or an editor. */
export function CopyImage({ path }: { path: string }) {
  const sessionId = useApp((s) => s.activeId);
  const fail = useApp((s) => s.fail);
  const copy = useCallback(() => copyImage(path, sessionId).catch((e) => { fail(e); throw e; }), [path, sessionId, fail]);
  return <CopyButton copy={copy} label={t('widget.copyImage')} />;
}

/** An outlined box on a shot, in its page pixels. */
type Box = NonNullable<Shot['boxes']>[number];
export type { Shot } from '../lib/gallery';

const pct = (part: number, whole: number) => `${(part / whole) * 100}%`;

/** The boxes of the problems found, over the picture they were measured on. */
function Boxes({ boxes, width, height }: { boxes: Box[]; width: number; height: number }) {
  return (
    <>
      {boxes.map((b, i) => (
        <i key={i} className={cx('find-box', b.bad && 'bad', b.on && 'on')} style={{ left: pct(b.x, width), top: pct(b.y, height), width: pct(b.width, width), height: pct(b.height, height) }} />
      ))}
    </>
  );
}

/** Full screen: arrows and the strip move between pictures, Esc closes. */
export function Viewer({ shots: initialShots, at, onClose }: { shots: Shot[]; at: number; onClose: () => void }) {
  const items = useActive((s) => s.items);
  const queued = useActive((s) => s.queued);
  const shots = useMemo(() => sessionGallery(items ?? [], queued ?? [], initialShots), [items, queued, initialShots]);
  const [path, setPath] = useState(initialShots[at]?.path ?? '');
  const i = galleryIndex(shots, path);
  const go = (d: number) => setPath((current) => shots[(galleryIndex(shots, current) + d + shots.length) % shots.length]?.path ?? current);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (!['Escape', 'ArrowRight', 'ArrowLeft'].includes(e.key)) return;
      e.preventDefault();
      e.stopPropagation();
      if (e.key === 'Escape') onClose();
      const delta = e.key === 'ArrowLeft' ? -1 : 1;
      if (e.key !== 'Escape') setPath((current) => shots[(galleryIndex(shots, current) + delta + shots.length) % shots.length]?.path ?? current);
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [shots, onClose]);
  const s = shots[i];
  if (!s) return null;
  // Over the whole window, outside the feed and its scrolling.
  return createPortal(
    <div className="viewer" role="dialog" aria-modal="true" aria-label={s.caption} onClick={onClose}>
      <div className="viewer-h" onClick={(e) => e.stopPropagation()}>
        <span className="trunc">{s.caption}</span>
        {s.width > 0 && s.height > 0 && <span className="num t3">{t('tool.imageSize', { width: s.width, height: s.height })}</span>}
        {shots.length > 1 && <span className="num t3">{t('widget.of', { at: i + 1, count: shots.length })}</span>}
        <span className="grow" />
        <CopyImage path={s.path} />
        <IconButton label={t('common.close')} icon="x" onClick={onClose} />
      </div>
      <div className="viewer-b" onClick={(e) => e.stopPropagation()}>
        {shots.length > 1 && <IconButton label={t('widget.prev')} icon="left" onClick={() => go(-1)} />}
        <ImageZoomSurface key={s.path} width={s.width} height={s.height}><span className="viewer-pic">
          <Picture path={s.path} alt={s.caption} foreground />
          {s.click && <i className="click-dot" style={{ left: `${(s.click.x / s.width) * 100}%`, top: `${(s.click.y / s.height) * 100}%` }} />}
          {s.boxes && <Boxes boxes={s.boxes} width={s.width} height={s.height} />}
        </span></ImageZoomSurface>
        {shots.length > 1 && <IconButton label={t('widget.next')} icon="right" onClick={() => go(1)} />}
      </div>
      {shots.length > 1 && (
        <div className="viewer-strip" onClick={(e) => e.stopPropagation()}>
          {shots.map((x, j) => (
            <button key={x.path} type="button" className={cx('viewer-th', j === i && 'on')} aria-label={t('widget.of', { at: j + 1, count: shots.length })} aria-current={j === i || undefined} onClick={() => setPath(x.path)}>
              <Picture path={x.path} alt="" />
            </button>
          ))}
        </div>
      )}
    </div>,
    document.querySelector('.win') ?? document.body,
  );
}

/** A generated set: same-size cells, a caption with model, size, time and cost. */
export function ImageGrid({ images, prompt }: { images: GeneratedImage[]; prompt: string }) {
  const [open, setOpen] = useState<number | null>(null);
  const [showPrompt, setShowPrompt] = useState(false);
  const first = images[0];
  if (!first) return null;
  const cost = images.reduce<number | null>((sum, im) => (im.cost_usd === null || sum === null ? null : sum + im.cost_usd), 0);
  const shots: Shot[] = images.map((im, i) => ({ path: im.path, caption: t('widget.variant', { at: i + 1, count: images.length }), width: im.width, height: im.height }));
  return (
    <div className="widget nest">
      <div className="widget-h">
        <span className="tool-ic k-rose"><Icon name="image" /></span>
        <span className="grow trunc-box"><b className="trunc">{t('tool.images', { count: images.length })}</b><small className="trunc">{first.model}</small></span>
        <span className="badge ok"><Icon name="check" />{t('status.done')}</span>
      </div>
      <div className={cx('img-grid', images.length === 1 && 'one')}>
        {images.map((im, i) => (
          <button key={im.path} type="button" className="img-cell" aria-label={t('widget.open', { at: i + 1 })} onClick={() => setOpen(i)}>
            <Picture path={im.path} alt={t('widget.variant', { at: i + 1, count: images.length })} ratio={images.length === 1 && im.width > 0 && im.height > 0 ? im.width / im.height : undefined} />
            {im.blurred && <span className="badge wait img-flag" data-tip={t('widget.blurredNote')}><Icon name="eye" />{t('widget.blurred')}</span>}
          </button>
        ))}
      </div>
      {showPrompt && prompt && <p className="widget-prompt">{prompt}</p>}
      <div className="widget-f">
        <span className="xs t3 num trunc">{[first.width > 0 && first.height > 0 ? t('tool.imageSize', { width: first.width, height: first.height }) : null, first.elapsed_ms > 0 ? fmtDuration(first.elapsed_ms) : null, cost !== null ? fmtCost(cost) : null].filter(Boolean).join(' · ')}</span>
        <span className="grow" />
        {prompt && <button type="button" className="btn btn-ghost btn-sm" aria-expanded={showPrompt} onClick={() => setShowPrompt(!showPrompt)}>{t('widget.prompt')}</button>}
        {images.length === 1 ? <CopyImage path={first.path} /> : <CopyButton text={images.map((im) => im.path).join('\n')} label={t('widget.copyPaths')} />}
      </div>
      {open !== null && <Viewer shots={shots} at={open} onClose={() => setOpen(null)} />}
    </div>
  );
}

/** A page or the screen as the step left it, with the click marked. */
export function ShotCard({ r, action }: { r: Extract<ToolResult, { kind: 'browser' }>; action: string }) {
  const [open, setOpen] = useState(false);
  const screen = r.url === 'screen';
  if (!r.frame_path) return null;
  const shot: Shot = { path: r.frame_path, caption: screen ? action : r.title || r.url, width: r.width, height: r.height, click: r.click };
  return (
    <div className="widget nest shot">
      <button type="button" className="shot-pic" aria-label={t('widget.openShot')} onClick={() => setOpen(true)}>
        <Picture path={r.frame_path} alt={shot.caption} />
        {r.click && <i className="click-dot" style={{ left: `${(r.click.x / r.width) * 100}%`, top: `${(r.click.y / r.height) * 100}%` }} />}
      </button>
      <div className="widget-f">
        <Icon name={screen ? 'monitor' : 'globe'} size="sm" />
        <span className="xs t2 trunc">{screen ? action : r.url}</span>
        <span className="grow" />
        {r.click && <span className="xs t3 num">{t('widget.clickAt', { x: Math.round(r.click.x), y: Math.round(r.click.y) })}</span>}
      </div>
      {open && <Viewer shots={[shot]} at={0} onClose={() => setOpen(false)} />}
    </div>
  );
}

/** The size and color scheme a shot of the app was taken at. */
function ViewMeta({ width, height, theme, locale }: { width: number; height: number; theme: 'light' | 'dark'; locale?: string | null }) {
  return (
    <span className="view-meta xs t3">
      <span className="num">{t('tool.imageSize', { width, height })}</span>
      <span className="row gap-1"><Icon name={theme === 'dark' ? 'moon' : 'sun'} size="sm" />{t(theme === 'dark' ? 'app.dark' : 'app.light')}</span>
      {locale && <span className="mono">{locale}</span>}
    </span>
  );
}

/** The app as the agent saw it: the shot, its address, the size and theme it was shown at. */
export function AppShotCard({ r, badge }: { r: Extract<ToolResult, { kind: 'app_view' }>; badge?: ReactNode }) {
  const [open, setOpen] = useState(false);
  if (!r.frame_path) return null;
  // A native app says where it runs; a web page, its address.
  const where = r.target ? targetLabel(r.target) : r.url;
  const shot: Shot = { path: r.frame_path, caption: r.title || where, width: r.width, height: r.height, click: r.click };
  return (
    <div className={cx('widget nest shot', r.target && `native on-${r.target.platform}`)}>
      <button type="button" className="shot-pic app-pic" aria-label={t('widget.openShot')} onClick={() => setOpen(true)}>
        <Picture path={r.frame_path} alt={shot.caption} />
        {r.click && <i className="click-dot" style={{ left: pct(r.click.x, r.width), top: pct(r.click.y, r.height) }} />}
      </button>
      <div className="widget-f">
        <Icon name={r.target ? targetIcon(r.target) : 'eye'} size="sm" />
        <span className="xs t2 trunc" data-tip={r.target ? r.url : undefined}>{where}</span>
        <span className="grow" />
        {badge}
        <ViewMeta width={r.width} height={r.height} theme={r.theme} locale={r.locale} />
      </div>
      {open && <Viewer shots={[shot]} at={0} onClose={() => setOpen(false)} />}
    </div>
  );
}

const ruleKey = (f: UiFinding) => `uicheck.${f.rule}` as const;

/**
 * The layout check: a tab per size and theme, the shot with every problem of it outlined,
 * and the problems as a list. Picking one marks its box.
 */
export function UiCheckCard({ r }: { r: Extract<ToolResult, { kind: 'ui_check' }> }) {
  const count = (j: number) => r.findings.filter((f) => f.shots.includes(j)).length;
  const busiest = r.shots.reduce((best, _, i) => (count(i) > count(best) ? i : best), 0);
  const [at, setAt] = useState(busiest);
  const [on, setOn] = useState<number | null>(null);
  const [open, setOpen] = useState(false);
  const s = r.shots[at];
  if (!s) return null;
  const here = r.findings.map((f, i) => ({ f, i })).filter(({ f }) => f.shots.includes(at));
  const boxes: Box[] = here.map(({ f, i }) => ({ ...f.rects[f.shots.indexOf(at)], bad: f.severity === 'error', on: on === i }));
  const errors = r.findings.filter((f) => f.severity === 'error').length;
  const where = r.target ? targetLabel(r.target) : r.url;
  const shot: Shot | null = s.frame_path ? { path: s.frame_path, caption: `${where} · ${t('tool.imageSize', { width: s.width, height: s.height })}`, width: s.width, height: s.height, boxes } : null;
  return (
    <div className={cx('widget nest uic', r.target && `native on-${r.target.platform}`)}>
      {r.shots.length > 1 && (
        <div className="uic-tabs" role="tablist" aria-label={t('uicheck.shots')}>
          {r.shots.map((x, j) => (
            <button key={j} type="button" role="tab" aria-selected={j === at} className={cx('uic-tab', j === at && 'on')} onClick={() => { setAt(j); setOn(null); }}>
              <Icon name={x.theme === 'dark' ? 'moon' : 'sun'} size="sm" />
              <span className="num">{t('tool.imageSize', { width: x.width, height: x.height })}</span>
              <span className={cx('uic-n num', count(j) > 0 && 'has')}>{count(j)}</span>
            </button>
          ))}
        </div>
      )}
      <div className="uic-b">
        {shot && (
          <button type="button" className={cx('shot-pic uic-pic', s.height > s.width && 'tall')} aria-label={t('widget.openShot')} onClick={() => setOpen(true)}>
            <Picture path={shot.path} alt={shot.caption} />
            <Boxes boxes={boxes} width={s.width} height={s.height} />
          </button>
        )}
        {here.length === 0 ? (
          <p className="uic-none"><Icon name="check" size="sm" />{t('uicheck.none')}</p>
        ) : (
          <ul className="uic-list">
            {here.map(({ f, i }) => (
              <li key={i}>
                <button type="button" className={cx('uic-row', on === i && 'on')} aria-pressed={on === i} data-tip={f.selector} onClick={() => setOn(on === i ? null : i)}>
                  <i className={cx('uic-sev', f.severity === 'error' ? 'bad' : 'warn')} />
                  <span className="uic-rule trunc">{t(ruleKey(f))}</span>
                  <span className="uic-m num">{f.measure}</span>
                  <span className="uic-sel trunc">{f.selector}</span>
                </button>
              </li>
            ))}
          </ul>
        )}
      </div>
      <div className="widget-f">
        <Icon name={r.target ? targetIcon(r.target) : 'grid'} size="sm" />
        <span className="xs t2 trunc" data-tip={r.target ? r.url : undefined}>{where}</span>
        <span className="grow" />
        <span className={cx('xs num', errors ? 'del' : 't3')}>{r.findings.length ? t('uicheck.count', { count: r.findings.length }) : t('uicheck.clean')}</span>
      </div>
      {open && shot && <Viewer shots={[shot]} at={0} onClose={() => setOpen(false)} />}
    </div>
  );
}
