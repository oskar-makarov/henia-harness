import type { MouseEvent } from 'react';

const CONTROLS = 'button, a, input, select, textarea, label, [role="button"]';

/**
 * Makes the whole card or row act on a click, not only its checkbox, radio or switch.
 * A click on a control inside the card (Install, Test run, the checkbox itself) is left to
 * that control, so nothing fires twice.
 */
export function onCard(act: (() => void) | undefined) {
  return (e: MouseEvent<HTMLElement>) => {
    if (!act) return;
    const control = (e.target as HTMLElement).closest(CONTROLS);
    if (control && control !== e.currentTarget && e.currentTarget.contains(control)) return;
    act();
  };
}
