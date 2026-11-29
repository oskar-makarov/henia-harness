import { describe, expect, it, vi } from 'vitest';
import type { MouseEvent } from 'react';
import { onCard } from './card';

/** A click whose target sits inside `control` (or inside nothing), on the card `card`. */
function click(card: object, control: object | null) {
  const target = { closest: () => control };
  const currentTarget = Object.assign(card, { contains: (el: unknown) => el === control });
  return { target, currentTarget } as unknown as MouseEvent<HTMLElement>;
}

describe('a card acts on a click anywhere on it', () => {
  it('acts when the click lands on plain card content', () => {
    const act = vi.fn();
    onCard(act)(click({}, null));
    expect(act).toHaveBeenCalledTimes(1);
  });

  it('leaves a click on a control inside the card to that control', () => {
    const act = vi.fn();
    onCard(act)(click({}, { tag: 'button' }));
    expect(act).not.toHaveBeenCalled();
  });

  it('acts when the card itself is the control that was hit', () => {
    const act = vi.fn();
    const card = {};
    onCard(act)(click(card, card));
    expect(act).toHaveBeenCalledTimes(1);
  });

  it('does nothing for a card that cannot be chosen', () => {
    expect(() => onCard(undefined)(click({}, null))).not.toThrow();
  });
});
