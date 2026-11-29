import { expect, it } from 'vitest';
import { fromB64url, toB64url, type Paired } from './client';
import { openRecovery, recoveryIdentity, sealRecovery } from './recovery';

const proof = { credentialId: 'test-passkey', secret: crypto.getRandomValues(new Uint8Array(32)) };
const paired: Paired = { relay: 'https://app.henia.site', computerId: 'c'.repeat(22), deviceId: 'd'.repeat(22), computerKey: crypto.getRandomValues(new Uint8Array(32)), token: 't'.repeat(43) };

it('recovers the same non-extractable identity and connection without storing the passkey secret', async () => {
  const capsule = await sealRecovery(paired, 'w'.repeat(43), proof);
  expect(JSON.stringify(capsule)).not.toContain(paired.token);
  const recovered = await openRecovery(capsule, proof);
  expect(recovered.paired).toEqual(paired);
  expect(recovered.device.publicKey).toEqual((await recoveryIdentity(proof.secret)).publicKey);
  expect(recovered.device.privateKey.extractable).toBe(false);
  await expect(crypto.subtle.exportKey('jwk', recovered.device.privateKey)).rejects.toThrow();
});

it('rejects a changed capsule, another passkey and a wrong PRF secret', async () => {
  const capsule = await sealRecovery(paired, 'w'.repeat(43), proof);
  const changed = fromB64url(capsule.data);changed[0] ^= 1;
  await expect(openRecovery({ ...capsule, data: toB64url(changed) }, proof)).rejects.toThrow();
  await expect(openRecovery(capsule, { ...proof, credentialId: 'different-key' })).rejects.toThrow();
  await expect(openRecovery(capsule, { ...proof, secret: crypto.getRandomValues(new Uint8Array(32)) })).rejects.toThrow();
});
