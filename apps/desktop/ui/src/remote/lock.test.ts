import { afterEach, describe, expect, it, vi } from 'vitest';
import { checkPin, discoverRecovery, makePin, MAX_PIN_TRIES, userVerified, validPin } from './lock';

afterEach(() => vi.unstubAllGlobals());

it('never restores a recovery secret without biometric verification or a PRF result', async () => {
  const auth = new Uint8Array(37);
  const secret = crypto.getRandomValues(new Uint8Array(32));
  const credential = { id: 'discoverable-key', response: { authenticatorData: auth.buffer }, getClientExtensionResults: () => ({ prf: { results: { first: secret.buffer } } }) };
  vi.stubGlobal('navigator', { credentials: { get: async () => credential } });
  await expect(discoverRecovery()).rejects.toThrow('not verified');
  auth[32] = 4;
  expect((await discoverRecovery()).secret).toEqual(secret);
  credential.getClientExtensionResults = () => ({} as ReturnType<typeof credential.getClientExtensionResults>);
  await expect(discoverRecovery()).rejects.toThrow('does not support');
});

describe('the phone lock', () => {
  it('reads the user verified flag of WebAuthn', () => {
    const data = new Uint8Array(37);
    data[32] = 0x01;
    expect(userVerified(data.buffer)).toBe(false);
    data[32] = 0x05;
    expect(userVerified(data.buffer)).toBe(true);
    expect(userVerified(new Uint8Array(10).buffer)).toBe(false);
  });

  it('keeps only a salted hash of the PIN and forgets after too many wrong ones', async () => {
    expect(validPin('12345')).toBe(false);
    expect(validPin('123456')).toBe(true);
    expect(validPin('12a456')).toBe(false);
    let config = await makePin('246810');
    expect(JSON.stringify(config)).not.toContain('246810');
    if (config.kind !== 'pin') throw new Error('pin');
    expect((await checkPin(config, '246810')).ok).toBe(true);
    for (let i = 1; i <= MAX_PIN_TRIES; i++) {
      const r = await checkPin(config as Extract<typeof config, { kind: 'pin' }>, '000000');
      expect(r.ok).toBe(false);
      expect(r.forget).toBe(i >= MAX_PIN_TRIES);
      config = r.config;
    }
  }, 60_000);
});

describe('the iPhone install hint', () => {
  it('shows in Safari on iPhone, not in the installed app or elsewhere', async () => {
    const { iosBrowser } = await import('./Gate');
    const iphone = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 Version/18.0 Mobile/15E148 Safari/604.1';
    expect(iosBrowser(iphone, false)).toBe(true);
    expect(iosBrowser(iphone, true)).toBe(false);
    expect(iosBrowser('Mozilla/5.0 (Linux; Android 15; Pixel 8) Chrome/140 Mobile Safari/537.36', false)).toBe(false);
  });
});
