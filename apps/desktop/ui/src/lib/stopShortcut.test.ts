import { describe, expect, it } from 'vitest';
import { isStopShortcut } from './stopShortcut';

const key = { key: 'Escape', ctrlKey: false, altKey: false, metaKey: false, shiftKey: false, repeat: false, isComposing: false, defaultPrevented: false };

describe('explicit stop shortcut', () => {
  it('requires Ctrl+Escape rather than an accidental Escape', () => {
    expect(isStopShortcut(key)).toBe(false);
    expect(isStopShortcut({ ...key, ctrlKey: true })).toBe(true);
    expect(isStopShortcut({ ...key, metaKey: true })).toBe(false);
  });

  it('ignores consumed events, held keys, composition and other combinations', () => {
    for (const extra of [{ altKey: true }, { shiftKey: true }, { metaKey: true }, { repeat: true }, { isComposing: true }, { defaultPrevented: true }, { key: 'Enter' }]) {
      expect(isStopShortcut({ ...key, ctrlKey: true, ...extra })).toBe(false);
    }
  });
});
