import { describe, expect, it } from 'vitest';
import { phoneViewport } from './phoneViewport';

const iphone = { height: 844, offsetTop: 0, innerHeight: 844 };

describe('phoneViewport', () => {
  it('takes the viewport as it is, never taller', () => {
    expect(phoneViewport(iphone)).toEqual({ height: 844, top: 0, keyboard: 0 });
    expect(phoneViewport({ ...iphone, height: 797, innerHeight: 797 }).height).toBe(797);
  });
  it('follows the visible part while the keyboard is up', () => {
    expect(phoneViewport({ ...iphone, height: 508 })).toEqual({ height: 508, top: 0, keyboard: 336 });
    expect(phoneViewport({ ...iphone, height: 508, offsetTop: 336 })).toEqual({ height: 508, top: 336, keyboard: 0 });
  });
});
