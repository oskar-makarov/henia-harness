// The phone's Noise against bytes made by the core's `snow` (noise.fixture.json).
import { describe, expect, it } from 'vitest';
import fixture from './noise.fixture.json';
import { importKeyPair, Initiator, NOISE_IK, NOISE_PAIR, PROLOGUE } from './noise';

const bytes = (hex: string) => Uint8Array.from(hex.match(/../g) ?? [], (h) => parseInt(h, 16));
const hex = (b: Uint8Array) => [...b].map((x) => x.toString(16).padStart(2, '0')).join('');
const text = (b: Uint8Array) => new TextDecoder().decode(b);

describe('Noise, as the core speaks it', () => {
  it('uses the same prologue', () => {
    expect(hex(PROLOGUE)).toBe(fixture.prologue);
  });

  for (const c of fixture.cases) {
    it(c.pattern, async () => {
      expect([NOISE_IK, NOISE_PAIR]).toContain(c.pattern);
      const s = await importKeyPair(bytes(fixture.phone.private), bytes(fixture.phone.public));
      const e = await importKeyPair(bytes(fixture.phone_ephemeral.private), bytes(fixture.phone_ephemeral.public));
      const i = await Initiator.create({
        pattern: c.pattern as typeof NOISE_IK,
        s,
        e,
        rs: bytes(fixture.computer.public),
        psk: c.psk ? bytes(c.psk) : undefined,
      });
      expect(hex(await i.writeMessage1(new TextEncoder().encode('hello')))).toBe(c.msg1);
      const { payload, transport } = await i.readMessage2(bytes(c.msg2));
      expect(text(payload)).toBe('world');
      expect(hex(await transport.encrypt(new TextEncoder().encode('\x01ping')))).toBe(c.phone_to_computer);
      expect(text(await transport.decrypt(bytes(c.computer_to_phone[0])))).toBe('\x01pong');
      expect(text(await transport.decrypt(bytes(c.computer_to_phone[1])))).toBe('\x01pong');
    });
  }

  it('refuses a replayed frame', async () => {
    const c = fixture.cases[0];
    const s = await importKeyPair(bytes(fixture.phone.private), bytes(fixture.phone.public));
    const e = await importKeyPair(bytes(fixture.phone_ephemeral.private), bytes(fixture.phone_ephemeral.public));
    const i = await Initiator.create({ pattern: NOISE_IK, s, e, rs: bytes(fixture.computer.public) });
    await i.writeMessage1(new TextEncoder().encode('hello'));
    const { transport } = await i.readMessage2(bytes(c.msg2));
    await transport.decrypt(bytes(c.computer_to_phone[0]));
    await expect(transport.decrypt(bytes(c.computer_to_phone[0]))).rejects.toThrow();
  });

  it('refuses a tampered handshake', async () => {
    const c = fixture.cases[1];
    const s = await importKeyPair(bytes(fixture.phone.private), bytes(fixture.phone.public));
    const e = await importKeyPair(bytes(fixture.phone_ephemeral.private), bytes(fixture.phone_ephemeral.public));
    // The wrong pairing secret: the computer's answer does not decrypt.
    const i = await Initiator.create({ pattern: NOISE_PAIR, s, e, rs: bytes(fixture.computer.public), psk: new Uint8Array(32).fill(8) });
    await i.writeMessage1(new TextEncoder().encode('hello'));
    await expect(i.readMessage2(bytes(c.msg2))).rejects.toThrow();
  });
});
