import { afterEach, expect, it } from 'vitest';
import { fmtDuration, fmtMessageTime, setLocale } from '../i18n';

afterEach(() => setLocale('en'));

it('carries rounded seconds into minutes, hours and days', () => {
  setLocale('en');
  const compact = (ms: number) => fmtDuration(ms).replace(/\s/g, '');
  expect(compact(-1)).toBe('0s');
  expect(compact(59_600)).toBe('1m');
  expect(compact(3_599_600)).toBe('1h');
  expect(compact(5_400_000)).toBe('1h30m');
  expect(compact(90_061_000)).toBe('1d1h1m1s');
});

it('shows a full date and clock for messages even on the same day', () => {
  setLocale('en');
  const at = new Date(2026, 10, 18, 14, 35).getTime();
  expect(fmtMessageTime(at)).toContain('2026');
  expect(fmtMessageTime(at)).toMatch(/2:35|14:35/);
  expect(fmtMessageTime(at)).not.toBe(fmtMessageTime(at + 86_400_000));
});
