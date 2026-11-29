// The phone's side of Noise (https://noiseprotocol.org/noise.html), only what Henia uses:
// the initiator of Noise_IK_25519_AESGCM_SHA256 (sessions) and
// Noise_IKpsk2_25519_AESGCM_SHA256 (pairing), over WebCrypto. The computer runs the
// responder with the `snow` crate; noise.fixture.json, written by the core's tests, keeps
// both sides byte for byte the same.

export const NOISE_IK = 'Noise_IK_25519_AESGCM_SHA256';
export const NOISE_PAIR = 'Noise_IKpsk2_25519_AESGCM_SHA256';
export const PROLOGUE = new TextEncoder().encode('henia-remote/1');

const subtle = () => globalThis.crypto.subtle;
const HASHLEN = 32;
const DHLEN = 32;
const TAGLEN = 16;

export interface KeyPair {
  /** Used only for X25519; non-extractable when made on the phone. */
  privateKey: CryptoKey;
  publicKey: Uint8Array;
}

/** Copies into a fresh ArrayBuffer, as WebCrypto wants. */
const buf = (bytes: Uint8Array): ArrayBuffer => bytes.slice().buffer;

export function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let at = 0;
  for (const p of parts) {
    out.set(p, at);
    at += p.length;
  }
  return out;
}

export async function generateKeyPair(extractable = false): Promise<KeyPair> {
  const pair = (await subtle().generateKey({ name: 'X25519' }, extractable, ['deriveBits'])) as CryptoKeyPair;
  return { privateKey: pair.privateKey, publicKey: new Uint8Array(await subtle().exportKey('raw', pair.publicKey)) };
}

const b64url = (bytes: Uint8Array) => btoa(String.fromCharCode(...bytes)).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');

/** A key pair from known bytes: tests only. */
export async function importKeyPair(privateKey: Uint8Array, publicKey: Uint8Array): Promise<KeyPair> {
  const jwk = { kty: 'OKP', crv: 'X25519', d: b64url(privateKey), x: b64url(publicKey) };
  return { privateKey: await subtle().importKey('jwk', jwk, { name: 'X25519' }, false, ['deriveBits']), publicKey };
}

async function dh(own: KeyPair, theirs: Uint8Array): Promise<Uint8Array> {
  const pub = await subtle().importKey('raw', buf(theirs), { name: 'X25519' }, false, []);
  return new Uint8Array(await subtle().deriveBits({ name: 'X25519', public: pub }, own.privateKey, DHLEN * 8));
}

async function hash(data: Uint8Array): Promise<Uint8Array> {
  return new Uint8Array(await subtle().digest('SHA-256', buf(data)));
}

async function hmac(key: Uint8Array, data: Uint8Array): Promise<Uint8Array> {
  const k = await subtle().importKey('raw', buf(key), { name: 'HMAC', hash: 'SHA-256' }, false, ['sign']);
  return new Uint8Array(await subtle().sign('HMAC', k, buf(data)));
}

async function hkdf(ck: Uint8Array, ikm: Uint8Array, n: 2 | 3): Promise<Uint8Array[]> {
  const temp = await hmac(ck, ikm);
  const out1 = await hmac(temp, Uint8Array.of(1));
  const out2 = await hmac(temp, concat(out1, Uint8Array.of(2)));
  if (n === 2) return [out1, out2];
  return [out1, out2, await hmac(temp, concat(out2, Uint8Array.of(3)))];
}

/** One direction of AES-256-GCM with the Noise nonce: 4 zero bytes, then a 64-bit counter. */
export class CipherState {
  private key: CryptoKey | null = null;
  private n = 0n;

  async init(key: Uint8Array) {
    this.key = await subtle().importKey('raw', buf(key), { name: 'AES-GCM' }, false, ['encrypt', 'decrypt']);
    this.n = 0n;
  }

  get ready() {
    return this.key !== null;
  }

  private nonce() {
    const iv = new Uint8Array(12);
    new DataView(iv.buffer).setBigUint64(4, this.n, false);
    return iv;
  }

  async encrypt(ad: Uint8Array, plaintext: Uint8Array): Promise<Uint8Array> {
    if (!this.key) return plaintext;
    if (this.n >= 0xffffffffffffffffn) throw new Error('Nonce exhausted');
    const out = await subtle().encrypt({ name: 'AES-GCM', iv: this.nonce(), additionalData: buf(ad), tagLength: TAGLEN * 8 }, this.key, buf(plaintext));
    this.n++;
    return new Uint8Array(out);
  }

  async decrypt(ad: Uint8Array, ciphertext: Uint8Array): Promise<Uint8Array> {
    if (!this.key) return ciphertext;
    // A failed decryption leaves the counter alone; the caller ends the channel anyway.
    const out = await subtle().decrypt({ name: 'AES-GCM', iv: this.nonce(), additionalData: buf(ad), tagLength: TAGLEN * 8 }, this.key, buf(ciphertext));
    this.n++;
    return new Uint8Array(out);
  }
}

class SymmetricState {
  cipher = new CipherState();
  ck: Uint8Array = new Uint8Array(HASHLEN);
  h: Uint8Array = new Uint8Array(HASHLEN);

  async init(protocol: string) {
    const name = new TextEncoder().encode(protocol);
    if (name.length <= HASHLEN) {
      this.h = new Uint8Array(HASHLEN);
      this.h.set(name);
    } else this.h = await hash(name);
    this.ck = this.h.slice();
  }

  async mixHash(data: Uint8Array) {
    this.h = await hash(concat(this.h, data));
  }

  async mixKey(ikm: Uint8Array) {
    const [ck, k] = await hkdf(this.ck, ikm, 2);
    this.ck = ck;
    await this.cipher.init(k);
  }

  async mixKeyAndHash(ikm: Uint8Array) {
    const [ck, h, k] = await hkdf(this.ck, ikm, 3);
    this.ck = ck;
    await this.mixHash(h);
    await this.cipher.init(k);
  }

  async encryptAndHash(plaintext: Uint8Array) {
    const out = await this.cipher.encrypt(this.h, plaintext);
    await this.mixHash(out);
    return out;
  }

  async decryptAndHash(ciphertext: Uint8Array) {
    const out = await this.cipher.decrypt(this.h, ciphertext);
    await this.mixHash(ciphertext);
    return out;
  }

  async split(): Promise<[CipherState, CipherState]> {
    const [k1, k2] = await hkdf(this.ck, new Uint8Array(0), 2);
    const a = new CipherState();
    const b = new CipherState();
    await a.init(k1);
    await b.init(k2);
    return [a, b];
  }
}

/** Both directions after the handshake. Frames must arrive in order, each exactly once. */
export class Transport {
  constructor(
    private send: CipherState,
    private receive: CipherState,
  ) {}

  encrypt(plaintext: Uint8Array) {
    return this.send.encrypt(new Uint8Array(0), plaintext);
  }

  decrypt(ciphertext: Uint8Array) {
    return this.receive.decrypt(new Uint8Array(0), ciphertext);
  }
}

export interface InitiatorOptions {
  pattern: typeof NOISE_IK | typeof NOISE_PAIR;
  /** The phone's static key. */
  s: KeyPair;
  /** The computer's static public key, from the QR code. */
  rs: Uint8Array;
  /** The pairing secret, for NOISE_PAIR. */
  psk?: Uint8Array;
  /** A fixed ephemeral key: tests only. */
  e?: KeyPair;
}

/** IK: `<- s ... -> e, es, s, ss` then `<- e, ee, se` (and `psk` for IKpsk2). */
export class Initiator {
  private state = new SymmetricState();
  private e: KeyPair | null = null;

  private constructor(private o: InitiatorOptions) {}

  static async create(o: InitiatorOptions) {
    if (o.pattern === NOISE_PAIR && o.psk?.length !== 32) throw new Error('Pairing needs a 32-byte secret');
    const i = new Initiator(o);
    await i.state.init(o.pattern);
    await i.state.mixHash(PROLOGUE);
    await i.state.mixHash(o.rs);
    return i;
  }

  private get psk() {
    return this.o.pattern === NOISE_PAIR;
  }

  async writeMessage1(payload: Uint8Array): Promise<Uint8Array> {
    const e = this.o.e ?? (await generateKeyPair());
    this.e = e;
    await this.state.mixHash(e.publicKey);
    if (this.psk) await this.state.mixKey(e.publicKey);
    await this.state.mixKey(await dh(e, this.o.rs));
    const s = await this.state.encryptAndHash(this.o.s.publicKey);
    await this.state.mixKey(await dh(this.o.s, this.o.rs));
    const body = await this.state.encryptAndHash(payload);
    return concat(e.publicKey, s, body);
  }

  async readMessage2(message: Uint8Array): Promise<{ payload: Uint8Array; transport: Transport }> {
    if (!this.e || message.length < DHLEN + TAGLEN) throw new Error('Bad handshake message');
    const re = message.slice(0, DHLEN);
    await this.state.mixHash(re);
    if (this.psk) await this.state.mixKey(re);
    await this.state.mixKey(await dh(this.e, re));
    await this.state.mixKey(await dh(this.o.s, re));
    if (this.psk) await this.state.mixKeyAndHash(this.o.psk!);
    const payload = await this.state.decryptAndHash(message.slice(DHLEN));
    const [send, receive] = await this.state.split();
    return { payload, transport: new Transport(send, receive) };
  }
}
