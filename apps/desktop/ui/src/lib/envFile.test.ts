import { describe, expect, it } from 'vitest';
import { isEnvFile, isStaleError, parseEnvLine } from './envFile';

describe('manual editor helpers', () => {
  it('recognises env files by name only', () => {
    for (const p of ['.env', 'app/.env.production', 'config/prod.env', '.ENV.local']) expect(isEnvFile(p), p).toBe(true);
    for (const p of ['env.txt', 'envelope.md', '.environment', 'src/.envrc']) expect(isEnvFile(p), p).toBe(false);
  });
  it('splits assignments and leaves comments alone', () => {
    expect(parseEnvLine('TOKEN=abc=def')).toEqual({ prefix: '', key: 'TOKEN', value: 'abc=def' });
    expect(parseEnvLine('export  A_B.c-d = "x y"')).toEqual({ prefix: 'export  ', key: 'A_B.c-d', value: ' "x y"' });
    expect(parseEnvLine('KEY=')).toEqual({ prefix: '', key: 'KEY', value: '' });
    for (const line of ['', '# A=1', '  # B=2', 'no equals', '=x', '1A=x']) expect(parseEnvLine(line), line).toBeNull();
  });
  it('detects the stale-file error of the bridge', () => {
    expect(isStaleError(new Error('Error: file changed on disk: read it again before saving'))).toBe(true);
    expect(isStaleError('Update the Office Python bridge to edit files.')).toBe(false);
  });
});
