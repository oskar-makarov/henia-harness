import { useEffect, useRef, useState } from 'react';
import { useImage, useNearViewport } from '../lib/files';
import { isImagePath, type Shot } from '../lib/gallery';
import { cx } from '../lib/format';
import { t } from '../i18n';
import { Icon } from './ui';
import { Viewer } from './Widgets';
import { useApp } from '../state/store';

/** A file attached to a message, with a preview when it is a supported image. */
export function AttachmentCard({ path, name, onRemove, gallery, localFile, foreground = false }: { path: string | null; name: string; onRemove?: () => void; gallery?: Shot[]; localFile?: Blob; foreground?: boolean }) {
  const image = isImagePath(name) || !!localFile?.type.startsWith('image/');
  const sessionId = useApp((s) => s.activeId);
  const { observe, visible } = useNearViewport(foreground);
  const localImage = useRef<HTMLImageElement>(null);
  useEffect(() => {
    const element = localImage.current;
    if (!localFile || !image || !element) return;
    const url = URL.createObjectURL(localFile);
    element.src = url;
    return () => { element.removeAttribute('src'); URL.revokeObjectURL(url); };
  }, [localFile, image]);
  const url = useImage(image && !localFile ? path : null, sessionId, { enabled: visible, priority: foreground });
  const [open, setOpen] = useState(false);
  const preview = image && localFile ? <img ref={localImage} alt={name} draggable={false} /> : image && url ? <img src={url} alt={name} draggable={false} /> : !path || (image && url === undefined) ? <span className="spin" /> : <Icon name={image ? 'image' : 'file'} />;
  const shots = gallery ?? (path ? [{ path, caption: name, width: 0, height: 0 }] : []);
  return (
    <span ref={observe} className={cx('attachment-card', !path && 'busy')} data-tip={path ?? name}>
      {image ? <button type="button" className="attachment-preview" aria-label={name} disabled={!path || (!localFile && !url)} onClick={() => setOpen(true)}>{preview}</button>
        : <span className="attachment-preview">{preview}</span>}
      <span className="attachment-name trunc">{name}</span>
      {onRemove && <button type="button" className="xbtn attachment-remove" aria-label={t('composer.removeFile', { name })} onClick={onRemove}><Icon name="x" size="xs" /></button>}
      {open && path && <Viewer shots={shots} at={Math.max(0, shots.findIndex((shot) => shot.path === path))} onClose={() => setOpen(false)} />}
    </span>
  );
}
