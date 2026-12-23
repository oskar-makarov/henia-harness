import { describe, expect, it } from 'vitest';
import { looksLong } from './UserText';

describe('folding of a long user message', () => {
  it('leaves a message of up to eight lines whole', () => {
    expect(looksLong('One line')).toBe(false);
    expect(looksLong(Array(8).fill('line').join('\n'))).toBe(false);
  });
  it('folds many short lines and one long paragraph alike', () => {
    expect(looksLong(Array(9).fill('').join('\n'))).toBe(true);
    expect(looksLong('word '.repeat(200))).toBe(true);
  });
});
