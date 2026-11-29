import { useState, type ReactNode } from 'react';
import { t } from '../i18n';
import { Icon } from './ui';

/** A titled list that starts folded, its count on the title: long lists of found items stay
    out of the way until opened. */
export function Fold({ title, count, picked, children }: { title: string; count: number; picked?: number; children: ReactNode }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="fold">
      <button type="button" className="fold-h" aria-expanded={open} onClick={() => setOpen(!open)}>
        <Icon name="right" size="xs" className="chv" />
        <span className="caps trunc">{title}</span>
        <span className="badge sq num fold-n">{picked != null && picked !== count ? t('fold.picked', { picked, count }) : count}</span>
      </button>
      {open && children}
    </div>
  );
}
