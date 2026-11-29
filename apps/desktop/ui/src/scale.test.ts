// The interface scale: its shortcuts on different keyboard layouts and its steps.
import { describe, expect, it } from 'vitest';
import { scaleKey, setScale, stepScale, useScale } from './lib/scale';

type Init = Partial<Pick<KeyboardEvent, 'key' | 'code' | 'ctrlKey' | 'metaKey' | 'shiftKey' | 'altKey'>>;
/** A key press as the handler reads it; the tests run without a DOM. */
const press = (init: Init) => ({ key: '', code: '', ctrlKey: false, metaKey: false, shiftKey: false, altKey: false, ...init }) as KeyboardEvent;
const key = (init: Init) => press({ ctrlKey: true, ...init });

describe('interface scale', () => {
  it('reads Ctrl = / + / - / 0 on a US and a German layout', () => {
    expect(scaleKey(key({ key: '=', code: 'Equal' }))).toBe(1);
    expect(scaleKey(key({ key: '+', code: 'Equal', shiftKey: true }))).toBe(1);
    // German: + is its own key, = is Shift+0 and must not reset.
    expect(scaleKey(key({ key: '+', code: 'BracketRight' }))).toBe(1);
    expect(scaleKey(key({ key: '=', code: 'Digit0', shiftKey: true }))).toBe(1);
    expect(scaleKey(key({ key: '-', code: 'Minus' }))).toBe(-1);
    expect(scaleKey(key({ key: '-', code: 'NumpadSubtract' }))).toBe(-1);
    expect(scaleKey(key({ key: '0', code: 'Digit0' }))).toBe(0);
    expect(scaleKey(key({ key: '0', code: 'Numpad0' }))).toBe(0);
  });

  it('leaves other keys and plain typing alone', () => {
    expect(scaleKey(press({ key: '=', code: 'Equal' }))).toBeNull();
    expect(scaleKey(key({ key: 'n', code: 'KeyN' }))).toBeNull();
    expect(scaleKey(key({ key: '0', code: 'Digit0', altKey: true }))).toBeNull();
  });

  it('steps through the presets and stops at the ends', () => {
    setScale(1);
    stepScale(1);
    expect(useScale.getState().scale).toBe(1.1);
    stepScale(1);
    stepScale(1);
    stepScale(1);
    expect(useScale.getState().scale).toBe(1.5);
    for (let i = 0; i < 8; i++) stepScale(-1);
    expect(useScale.getState().scale).toBe(0.8);
    setScale(1);
    expect(useScale.getState().scale).toBe(1);
  });
});
