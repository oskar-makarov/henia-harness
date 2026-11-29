import { describe, expect, it } from 'vitest';
import { reusePaired, type PairLink, type Paired } from './client';

const key = Uint8Array.from({ length: 32 }, (_, i) => i);
const paired: Paired = { relay: 'https://relay.example', computerId: 'computer-1', computerKey: key, deviceId: 'device', token: 'token' };
const link: PairLink = { relay: paired.relay, computerId: paired.computerId, computerKey: key.slice(), secret: new Uint8Array(32) };

describe('reusePaired', () => {
  it('reuses stored pairing for the same relay, computer and public key', () => {
    expect(reusePaired(paired, link)).toBe(true);
  });

  it('does not reuse credentials for another computer, relay or computer key', () => {
    expect(reusePaired(paired, { ...link, computerId: 'computer-2' })).toBe(false);
    expect(reusePaired(paired, { ...link, relay: 'https://other.example' })).toBe(false);
    const otherKey = key.slice();
    otherKey[0] ^= 0xff;
    expect(reusePaired(paired, { ...link, computerKey: otherKey })).toBe(false);
  });

  it('requires saved credentials', () => {
    expect(reusePaired(undefined, link)).toBe(false);
  });
});
