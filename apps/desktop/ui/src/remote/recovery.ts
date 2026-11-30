// The relay keeps only a passkey-encrypted capsule. PRF secrets and Noise private keys never leave this device.
import type { Transport as CoreTransport } from '../protocol/types';
import { fromB64url, toB64url, type Paired } from './client';
import { concat, generateKeyPair, type KeyPair } from './noise';
import type { RecoveryProof } from './lock';
import { kvGet, kvSet } from './kv';

interface Meta { tag: string; writer: string }
interface Capsule { v: 1; iv: string; data: string }
const text = new TextEncoder();
const domain = (label: string, secret: Uint8Array) => crypto.subtle.digest('SHA-256', concat(text.encode(label), secret).slice().buffer);
export const recoveryTag = async (id: string) => [...new Uint8Array(await crypto.subtle.digest('SHA-256', text.encode(id)))].map((byte) => byte.toString(16).padStart(2, '0')).join('');

/** RFC 8410 PKCS#8 + X25519 base point: import a PRF-derived key without ever exporting it. */
export async function recoveryIdentity(secret: Uint8Array): Promise<KeyPair> {
  const seed = new Uint8Array(await domain('henia-recovery-noise-v1', secret));
  const pkcs8 = concat(Uint8Array.of(0x30,0x2e,0x02,0x01,0,0x30,5,6,3,0x2b,0x65,0x6e,4,0x22,4,0x20), seed);
  const privateKey = await crypto.subtle.importKey('pkcs8', pkcs8.slice().buffer, { name: 'X25519' }, false, ['deriveBits']);
  seed.fill(0);pkcs8.fill(0);
  const base = new Uint8Array(32);base[0] = 9;
  const publicBase = await crypto.subtle.importKey('raw', base, { name: 'X25519' }, false, []);
  const publicKey = new Uint8Array(await crypto.subtle.deriveBits({ name: 'X25519', public: publicBase }, privateKey, 256));
  return { privateKey, publicKey };
}
const encryptionKey = async (secret: Uint8Array) => crypto.subtle.importKey('raw', await domain('henia-recovery-capsule-v1', secret), 'AES-GCM', false, ['encrypt', 'decrypt']);

export async function sealRecovery(paired: Paired, writer: string, proof: RecoveryProof): Promise<Capsule> {
  const tag = await recoveryTag(proof.credentialId), iv = crypto.getRandomValues(new Uint8Array(12));
  const plain = text.encode(JSON.stringify({ paired: { ...paired, computerKey: toB64url(paired.computerKey) }, writer }));
  const encrypted = await crypto.subtle.encrypt({ name: 'AES-GCM', iv, additionalData: text.encode(tag) }, await encryptionKey(proof.secret), plain);
  plain.fill(0);
  return { v: 1, iv: toB64url(iv), data: toB64url(new Uint8Array(encrypted)) };
}

export async function openRecovery(capsule: Capsule, proof: RecoveryProof): Promise<{ paired: Paired; writer: string; device: KeyPair }> {
  if (capsule.v !== 1 || typeof capsule.data !== 'string' || capsule.data.length > 6000) throw new Error('Invalid recovery capsule.');
  const decrypted = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: fromB64url(capsule.iv).slice().buffer, additionalData: text.encode(await recoveryTag(proof.credentialId)) }, await encryptionKey(proof.secret), fromB64url(capsule.data).slice().buffer);
  const value = JSON.parse(new TextDecoder().decode(decrypted));
  new Uint8Array(decrypted).fill(0);
  const paired: Paired = { ...value.paired, computerKey: fromB64url(value.paired.computerKey) };
  const id = /^[A-Za-z0-9_-]{22}$/, token = /^[A-Za-z0-9_-]{43}$/;
  const relay = new URL(paired.relay);
  const secure = relay.protocol === 'https:' || (relay.protocol === 'http:' && ['127.0.0.1', 'localhost', '[::1]'].includes(relay.hostname));
  if (!id.test(paired.deviceId) || !id.test(paired.computerId) || !token.test(paired.token) || !token.test(value.writer) || paired.computerKey.length !== 32 || relay.origin !== paired.relay || !secure) throw new Error('Invalid recovered device.');
  return { paired, writer: value.writer, device: await recoveryIdentity(proof.secret) };
}

export async function saveRecovery(paired: Paired, proof: RecoveryProof, transport: CoreTransport) {
  const tag = await recoveryTag(proof.credentialId), old = await kvGet<Meta>('recovery');
  const writer = old?.tag === tag ? old.writer : toB64url(crypto.getRandomValues(new Uint8Array(32)));
  const capsule = await sealRecovery(paired, writer, proof);
  const url = `/v1/recovery/${tag}`;
  const saved = await fetch(url, { method: 'PUT', headers: { Authorization: `Bearer ${writer}`, 'Content-Type': 'application/json' }, body: JSON.stringify(capsule), signal: AbortSignal.timeout(15000) });
  if (!saved.ok) throw new Error('The recovery capsule could not be saved.');
  try {
    const device = await recoveryIdentity(proof.secret);
    await transport.request({ type: 'SetRemoteRecoveryKey', device_id: paired.deviceId, public_key: toB64url(device.publicKey) });
  } catch (error) {
    if (old?.tag !== tag) await fetch(url, { method: 'DELETE', headers: { Authorization: `Bearer ${writer}` }, signal: AbortSignal.timeout(5000) }).catch(() => undefined);
    throw error;
  }
  await kvSet('recovery', { tag, writer } satisfies Meta);
}

/**
 * A restored phone shares the identity of the phone that saved the capsule, so revoking one
 * would cut off both. Connected with the recovery key, it asks the computer for a device of
 * its own. The computer refuses phones that are already their own device.
 */
export async function forkRestored(paired: Paired, transport: CoreTransport, name: string): Promise<{ paired: Paired; device: KeyPair }> {
  const device = await generateKeyPair();
  const { device_id, token } = await transport.request({ type: 'ForkRemoteDevice', device_id: paired.deviceId, public_key: toB64url(device.publicKey), name });
  return { paired: { ...paired, deviceId: device_id, token }, device };
}

export async function restoreRecovery(proof: RecoveryProof) {
  const tag = await recoveryTag(proof.credentialId);
  const response = await fetch(`/v1/recovery/${tag}`, { cache: 'no-store', signal: AbortSignal.timeout(15000) });
  if (!response.ok) throw new Error('No saved access exists for this passkey.');
  return { ...await openRecovery(await response.json(), proof), tag };
}
