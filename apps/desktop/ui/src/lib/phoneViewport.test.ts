import { describe, expect, it } from 'vitest';
import { phoneViewport } from './phoneViewport';

const iphone = { height: 844, offsetTop: 0, innerHeight: 844, screenHeight: 844, safeTop: 47, installedIos: true };

describe('phoneViewport', () => {
  it('takes the viewport as it is when it fills the screen', () => {
    expect(phoneViewport(iphone)).toEqual({ height: 844, top: 0, keyboard: 0 });
  });
  it('fills the screen when the installed iPhone app reports a viewport short by the status bar', () => {
    expect(phoneViewport({ ...iphone, height: 797, innerHeight: 797 })).toEqual({ height: 844, top: 0, keyboard: 0 });
  });
  it('trusts the viewport in a browser tab, where the bars really take that room', () => {
    expect(phoneViewport({ ...iphone, installedIos: false, height: 797, innerHeight: 797 }).height).toBe(797);
    // Shorter by more than the status bar: not the WebKit fault.
    expect(phoneViewport({ ...iphone, height: 760, innerHeight: 760 }).height).toBe(760);
  });
  it('follows the visible part while the keyboard is up', () => {
    expect(phoneViewport({ ...iphone, height: 508 })).toEqual({ height: 508, top: 0, keyboard: 336 });
    expect(phoneViewport({ ...iphone, height: 508, offsetTop: 336 })).toEqual({ height: 508, top: 336, keyboard: 0 });
  });
});
