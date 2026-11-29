import { describe, expect, it } from 'vitest';
import { shortcutOf } from '../components/QuickKeyGroup';

const press = (key: string, code: string, mods: Partial<Record<'ctrlKey' | 'altKey' | 'shiftKey' | 'metaKey', boolean>> = {}) => ({ key, code, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...mods });

describe('shortcutOf', () => {
  it('writes modifiers then the physical key', () => {
    expect(shortcutOf(press(' ', 'Space', { ctrlKey: true, altKey: true }))).toBe('Ctrl+Alt+Space');
    expect(shortcutOf(press('Å', 'KeyA', { altKey: true, shiftKey: true }))).toBe('Alt+Shift+A');
    expect(shortcutOf(press('!', 'Digit1', { ctrlKey: true, shiftKey: true }))).toBe('Ctrl+Shift+1');
  });
  it('waits while only modifiers are down', () => {
    expect(shortcutOf(press('Control', 'ControlLeft', { ctrlKey: true }))).toBeNull();
  });
});
