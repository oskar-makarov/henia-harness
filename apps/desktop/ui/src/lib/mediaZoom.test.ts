import { expect, it } from 'vitest';
import { wheelZoom } from './mediaZoom';

it('zooms in both directions and normalizes line and page wheel events', () => {
  expect(wheelZoom(1, -100)).toBeGreaterThan(1);
  expect(wheelZoom(1, 100)).toBeLessThan(1);
  expect(wheelZoom(1, -1, 1)).toBe(wheelZoom(1, -16));
  expect(wheelZoom(1, -1, 2)).toBe(wheelZoom(1, -800));
  expect(wheelZoom(wheelZoom(1, -100), 100)).toBeCloseTo(1);
});

it('bounds extreme gestures and ignores invalid wheel input', () => {
  expect(wheelZoom(1, -100000)).toBe(4);
  expect(wheelZoom(1, 100000)).toBe(0.25);
  expect(wheelZoom(1, Number.NaN)).toBe(1);
  expect(wheelZoom(1, Number.POSITIVE_INFINITY)).toBe(1);
  expect(wheelZoom(1, 0)).toBe(1);
});
