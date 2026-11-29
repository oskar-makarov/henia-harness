import { useEffect, useRef, useState } from 'react';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { cx } from '../lib/format';

/**
 * The session title edited in place: Enter or leaving keeps it, Escape drops it. The core
 * keeps the user's title; titles made from the conversation no longer replace it.
 */
export function TitleField({ id, initial, className }: { id: string; initial: string; className?: string }) {
  const [title, setTitle] = useState(initial);
  const done = useRef(false);
  const field = useRef<HTMLInputElement>(null);
  // All of it selected, with the start of the title in view.
  useEffect(() => {
    const el = field.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(0, el.value.length, 'backward');
    el.scrollLeft = 0;
  }, []);
  const finish = (keep: boolean) => {
    if (done.current) return;
    done.current = true;
    const app = useApp.getState();
    if (keep) void app.renameSession(id, title);
    else app.startRename(null);
  };
  return (
    <input
      className={cx('input title-in', className)}
      ref={field}
      maxLength={200}
      value={title}
      aria-label={t('session.rename')}
      placeholder={t('session.renamePlaceholder')}
      onChange={(e) => setTitle(e.target.value)}
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        e.stopPropagation();
        if (e.key === 'Enter') finish(true);
        if (e.key === 'Escape') finish(false);
      }}
      onBlur={() => finish(true)}
    />
  );
}
