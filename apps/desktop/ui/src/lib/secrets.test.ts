import { describe, expect, it } from 'vitest';
import { credentialName } from './secrets';

describe('credentialName', () => {
  it('names known kinds of keys', () => {
    expect(credentialName('ghp_' + 'a1B2'.repeat(9))).toBe('GITHUB_TOKEN');
    expect(credentialName('sk-ant-api03-' + 'x9'.repeat(20))).toBe('ANTHROPIC_API_KEY');
    expect(credentialName('sk-proj-' + 'Ab3'.repeat(10))).toBe('OPENAI_API_KEY');
    expect(credentialName('-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----')).toBe('PRIVATE_KEY');
    expect(credentialName('AKIAABCDEFGHIJKLMNOP')).toBe('AWS_ACCESS_KEY_ID');
  });

  it('takes a long random token as an API key', () => {
    expect(credentialName('q8Zr4Lm2Xv9Tn5Bw7Yk3Hs6Jd1Pf0Gc2')).toBe('API_KEY');
  });

  it('leaves prose, paths, addresses and plain words alone', () => {
    for (const text of ['Please fix the flaky test on Windows today', 'C:\\Users\\ann\\projects\\henia\\src', 'https://github.com/henia-app/henia/pull/12', 'abcdefghijklmnopqrstuvwxyzabcdefgh', 'short']) {
      expect(credentialName(text)).toBeNull();
    }
  });
});
