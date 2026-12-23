// Whether a card has stood in its place long enough to be clicked.
import { useEffect, useState } from 'react';
import { SETTLE_MS } from './attention';

/** `layout`: what the queue shows now; it changes when any card comes, goes or moves. Without one, always. */
export function useSettled(layout: string | undefined): boolean {
  const [settled, setSettled] = useState<string | null>(null);
  useEffect(() => {
    if (layout === undefined) return;
    const timer = setTimeout(() => setSettled(layout), SETTLE_MS);
    return () => clearTimeout(timer);
  }, [layout]);
  return layout === undefined || settled === layout;
}
