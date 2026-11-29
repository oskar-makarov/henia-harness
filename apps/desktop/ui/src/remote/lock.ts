// The phone app's lock (docs/remote.md, Phone lock): the phone's own Face ID, fingerprint or
// PIN through WebAuthn when it has a platform authenticator, else a PIN of our own. Asked
// after 15 minutes without a touch and before "Allow once". A local gate against someone
// holding the phone: it does not encrypt the device key.
import { fromB64url, toB64url } from './client';

export type LockConfig = { kind: 'webauthn'; credentialId: string } | { kind: 'pin'; salt: string; hash: string; wrong: number };
export interface RecoveryProof { credentialId: string; secret: Uint8Array }
const PRF_INPUT = new TextEncoder().encode('henia-phone-recovery-v1');
const prf = { prf: { eval: { first: PRF_INPUT } } } as AuthenticationExtensionsClientInputs;
function recoveryProof(credential: PublicKeyCredential, receive?: (proof: RecoveryProof) => void) {
  const result = credential.getClientExtensionResults() as AuthenticationExtensionsClientOutputs & { prf?: { results?: { first?: ArrayBuffer } } };
  const secret = result.prf?.results?.first;
  if (secret?.byteLength === 32) receive?.({ credentialId: credential.id, secret: new Uint8Array(secret) });
}

export const IDLE_MS = 15 * 60_000;
export const MAX_PIN_TRIES = 10;
export const PIN_ROUNDS = 310_000;
export const PIN_LENGTH = 6;

const random = (n: number) => crypto.getRandomValues(new Uint8Array(n));

export async function platformAvailable(): Promise<boolean> {
  try {
    return (await globalThis.PublicKeyCredential?.isUserVerifyingPlatformAuthenticatorAvailable?.()) ?? false;
  } catch {
    return false;
  }
}

/** Whether the authenticator verified the user: the UV bit of the flags byte. */
export function userVerified(authenticatorData: ArrayBuffer): boolean {
  const data = new Uint8Array(authenticatorData);
  return data.length > 32 && (data[32] & 0x04) !== 0;
}

/** Makes a passkey on this phone, used only to unlock this app. */
export async function createPasskey(deviceName: string, receive?: (proof: RecoveryProof) => void): Promise<LockConfig> {
  const credential = (await navigator.credentials.create({
    publicKey: {
      challenge: random(32),
      rp: { name: 'Henia' },
      user: { id: random(16), name: 'Henia', displayName: deviceName },
      pubKeyCredParams: [
        { type: 'public-key', alg: -7 },
        { type: 'public-key', alg: -257 },
      ],
      authenticatorSelection: { authenticatorAttachment: 'platform', userVerification: 'required', residentKey: 'required' },
      extensions: prf,
      timeout: 60_000,
    },
  })) as PublicKeyCredential | null;
  if (!credential) throw new Error('The phone did not make a key.');
  recoveryProof(credential, receive);
  return { kind: 'webauthn', credentialId: toB64url(new Uint8Array(credential.rawId)) };
}

export async function verifyPasskey(config: Extract<LockConfig, { kind: 'webauthn' }>, receive?: (proof: RecoveryProof) => void): Promise<boolean> {
  const credential = (await navigator.credentials.get({
    publicKey: {
      challenge: random(32),
      allowCredentials: [{ type: 'public-key', id: fromB64url(config.credentialId).slice().buffer }],
      userVerification: 'required',
      extensions: prf,
      timeout: 60_000,
    },
  })) as PublicKeyCredential | null;
  const response = credential?.response as AuthenticatorAssertionResponse | undefined;
  if (!response || !userVerified(response.authenticatorData) || !credential) return false;
  recoveryProof(credential, receive);
  return true;
}

/** Discover the same passkey in a fresh PWA store; the biometric prompt is initiated by a tap. */
export async function discoverRecovery(): Promise<RecoveryProof> {
  const credential = await navigator.credentials.get({ publicKey: { challenge: random(32), userVerification: 'required', extensions: prf, timeout: 60_000 } }) as PublicKeyCredential | null;
  if (!credential || !userVerified((credential.response as AuthenticatorAssertionResponse).authenticatorData)) throw new Error('Recovery was not verified.');
  let proof: RecoveryProof | undefined;
  recoveryProof(credential, (value) => { proof = value; });
  if (!proof) throw new Error('This passkey does not support protected recovery.');
  return proof;
}

export async function pinHash(pin: string, salt: Uint8Array, rounds = PIN_ROUNDS): Promise<string> {
  const key = await crypto.subtle.importKey('raw', new TextEncoder().encode(pin), 'PBKDF2', false, ['deriveBits']);
  const bits = await crypto.subtle.deriveBits({ name: 'PBKDF2', hash: 'SHA-256', salt: salt.slice().buffer, iterations: rounds }, key, 256);
  return toB64url(new Uint8Array(bits));
}

export const validPin = (pin: string) => /^\d+$/.test(pin) && pin.length >= PIN_LENGTH && pin.length <= 12;

export async function makePin(pin: string): Promise<LockConfig> {
  if (!validPin(pin)) throw new Error('Use at least 6 digits.');
  const salt = random(16);
  return { kind: 'pin', salt: toB64url(salt), hash: await pinHash(pin, salt), wrong: 0 };
}

/** Checks a PIN. `forget` is true once too many wrong PINs were typed. */
export async function checkPin(config: Extract<LockConfig, { kind: 'pin' }>, pin: string): Promise<{ ok: boolean; config: LockConfig; forget: boolean }> {
  const ok = (await pinHash(pin, fromB64url(config.salt))) === config.hash;
  const wrong = ok ? 0 : config.wrong + 1;
  return { ok, config: { ...config, wrong }, forget: wrong >= MAX_PIN_TRIES };
}
