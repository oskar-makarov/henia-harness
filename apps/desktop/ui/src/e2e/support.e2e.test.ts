// The support form and the summary of past usage end to end: the UI's own logic
// (lib/support, lib/privacy) talks to the real core over its WebSocket, and the core talks
// to a stand-in server that, like the real one, asks a proof of work for support and knows an
// install for the summary only after a batch from it. Run with `npm run test:e2e`.
import { createHash } from 'node:crypto';
import { createServer, type Server } from 'node:http';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { Core, until } from './harness';

/** Work the stand-in asks for: little, so tests stay quick. */
const BITS = 10;
const zeroBits = (digest: Buffer) => {
  let bits = 0;
  for (const byte of digest) {
    if (byte) return bits + Math.clz32(byte) - 24;
    bits += 8;
  }
  return bits;
};

/** The update server as support sees it. `seen`: path and status, in order. */
class Stub {
  base = '';
  seen: { path: string; status: number }[] = [];
  known = new Set<string>();
  supportBodies: Buffer[] = [];
  summaries: string[] = [];
  challenges: string[] = [];
  private server: Server = createServer((req, res) => {
    const chunks: Buffer[] = [];
    req.on('data', (c: Buffer) => chunks.push(c));
    req.on('end', () => {
      const body = Buffer.concat(chunks);
      const path = req.url ?? '';
      const answer = (status: number, json?: object) => {
        this.seen.push({ path, status });
        res.writeHead(status, { 'Content-Type': 'application/json' }).end(json ? JSON.stringify(json) : '');
      };
      if (path === '/v1/telemetry') {
        this.known.add((JSON.parse(body.toString()) as { install_id: string }).install_id);
        return answer(202, { accepted: 0 });
      }
      if (path === '/v1/support/challenge') {
        const challenge = `c${this.challenges.length}`;
        this.challenges.push(challenge);
        return answer(200, { challenge, bits: BITS, expires: Date.now() + 600_000 });
      }
      if (path === '/v1/support') {
        this.supportBodies.push(body);
        const text = body.toString('latin1');
        const field = (name: string) => new RegExp(`name="${name}"\\r\\n\\r\\n([^\\r]*)`).exec(text)?.[1] ?? '';
        const challenge = field('challenge');
        const done = this.challenges.includes(challenge) && zeroBits(createHash('sha256').update(`${challenge}:${field('nonce')}`).digest()) >= BITS;
        return done ? answer(201, { id: 'HN-1' }) : answer(400, { error: 'invalid', field: 'challenge' });
      }
      if (path === '/v1/telemetry/summary') {
        const id = (JSON.parse(body.toString()) as { install_id: string }).install_id;
        const again = this.summaries.some((s) => s.includes(id));
        this.summaries.push(body.toString());
        return answer(!this.known.has(id) ? 403 : again ? 409 : 202);
      }
      answer(404);
    });
  });
  start = () =>
    new Promise<void>((done) =>
      this.server.listen(0, '127.0.0.1', () => {
        const a = this.server.address();
        this.base = `http://127.0.0.1:${typeof a === 'object' && a ? a.port : 0}`;
        done();
      }),
    );
  close = () => this.server.close();
}

const stub = new Stub();

async function connect() {
  const core = new Core({ HENIA_TELEMETRY_BASE: stub.base, HENIA_TELEMETRY_EVERY_MS: '300', HENIA_NO_BROWSER: '1' });
  await core.start();
  vi.resetModules();
  (globalThis as { location?: { search: string } }).location = { search: `?core=${encodeURIComponent(core.url)}` };
  const privacy = await import('../lib/privacy');
  const support = await import('../lib/support');
  const { transport } = await import('../transport');
  return { core, privacy, support, transport };
}

const form = { name: 'Ann Example', email: 'ann@example.test', message: 'It stops\nwhen I open a project.', accepted: true };

/** A PNG of `size` bytes as the form keeps it. */
function png(size: number, i: number) {
  const bytes = Buffer.alloc(size, 7);
  Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]).copy(bytes);
  return { id: `i${i}`, name: `shot-${i}.png`, type: 'image/png', size, data: bytes.toString('base64'), preview: '' };
}

beforeAll(() => stub.start(), 60_000);
afterAll(() => stub.close());

describe('support against the real core', () => {
  it('prepares immutable metadata locally and uploads it only with an explicit diagnostic ID', async () => {
    const { core, privacy, support } = await connect();
    try {
      await privacy.usePrivacy.getState().load();
      await privacy.usePrivacy.getState().agree(false);
      stub.seen = []; stub.supportBodies = [];
      const preview = await support.prepareSupportDiagnostics(null);
      expect(preview.id).toMatch(/^[a-f0-9]{32}$/);
      expect(preview.bytes).toBeLessThanOrEqual(2097152);
      expect(preview.expires_at - preview.created_at).toBe(600_000);
      expect(stub.supportBodies).toHaveLength(0);
      expect(await support.sendSupport(form, [])).toEqual({ result: 'sent', id: 'HN-1' });
      expect(stub.supportBodies[0].toString('utf8')).not.toContain('name="diagnostics"');
      expect(await support.sendSupport(form, [], preview)).toEqual({ result: 'sent', id: 'HN-1' });
      const body = stub.supportBodies[1].toString('utf8');
      const part = body.split('filename="diagnostics.json"')[1];
      expect(part).toBeDefined();
      const json = part.slice(part.indexOf('\r\n\r\n') + 4).split('\r\n--')[0];
      expect(Buffer.byteLength(json)).toBe(preview.bytes);
      expect(createHash('sha256').update(json).digest('hex')).toBe(preview.sha256);
      const packet = JSON.parse(json);
      expect(Object.keys(packet).sort()).toEqual(['app_version', 'created_at', 'schema', 'sources']);
      expect(packet.sources.map((s: { kind: string }) => s.kind)).toEqual(['desktop']);
    } finally { await core.stop(); }
  }, 300_000);
  it('goes to everyone with a proof of work, and with the install id only while usage data is on', async () => {
    const { core, privacy, support, transport } = await connect();
    try {
      stub.seen = [];
      stub.supportBodies = [];
      await privacy.usePrivacy.getState().load();
      // Usage data never chosen: the message goes after the work, without an id or a batch.
      expect(await support.sendSupport(form, [])).toEqual({ result: 'sent', id: 'HN-1' });
      expect(stub.seen).toEqual([{ path: '/v1/support/challenge', status: 200 }, { path: '/v1/support', status: 201 }]);
      expect(stub.supportBodies[0].toString('latin1')).not.toContain('name="install_id"');

      await privacy.usePrivacy.getState().agree(false);
      expect(await support.sendSupport(form, [png(2000, 0)])).toEqual({ result: 'sent', id: 'HN-1' });
      const body = stub.supportBodies[1].toString('latin1');
      for (const field of ['install_id', 'name', 'email', 'message', 'app_version', 'os', 'terms_version', 'privacy_version', 'challenge', 'nonce']) expect(body).toContain(`name="${field}"`);
      expect(body).toContain(`name="terms_version"\r\n\r\n${support.TERMS_VERSION}`);
      expect(body).toContain('name="image"; filename="shot-0.png"');
      // The complete list on the consent screen names exactly the fields that went out.
      const { supportFields } = await import('../lib/collected');
      const schema = JSON.parse((await transport.request({ type: 'GetTelemetrySchema' })).schema);
      const names = [...new Set([...body.matchAll(/form-data; name="([^"]+)"/g)].map((m) => m[1]))].sort();
      expect(names).toEqual(supportFields(schema).map((f) => f.name).sort());
    } finally {
      await core.stop();
    }
  }, 300_000);

  it('carries five images of 5 MB over the WebSocket in one message', async () => {
    const { core, privacy, support } = await connect();
    try {
      stub.supportBodies = [];
      await privacy.usePrivacy.getState().load();
      await privacy.usePrivacy.getState().agree(false);
      const images = [0, 1, 2, 3, 4].map((i) => png(support.MAX_IMAGE_BYTES, i));
      expect(await support.sendSupport(form, images)).toEqual({ result: 'sent', id: 'HN-1' });
      const body = stub.supportBodies[0];
      expect(body.length).toBeGreaterThan(25 * 1024 * 1024);
      expect(body.toString('latin1').match(/name="image"; filename=/g)).toHaveLength(5);
    } finally {
      await core.stop();
    }
  }, 300_000);
});

describe('the summary of past usage against the real core', () => {
  it('goes once, after the first batch, and is what the preview showed', async () => {
    const { core, privacy, transport } = await connect();
    try {
      stub.seen = [];
      stub.summaries = [];
      await privacy.usePrivacy.getState().load();
      await privacy.usePrivacy.getState().loadPast();
      const preview = JSON.parse(privacy.usePrivacy.getState().past ?? '{}') as { install_id: unknown; days: unknown[] };
      expect(preview.install_id).toBeNull();
      await privacy.usePrivacy.getState().agree(true);
      await until(() => stub.summaries.length > 0, 'the summary at the server', 20_000);
      const sent = JSON.parse(stub.summaries[0]) as { install_id: string; days: unknown[] };
      expect(sent.install_id).toBe(privacy.usePrivacy.getState().status?.install_id);
      expect(sent.days).toEqual(preview.days);
      // And for the summary: every key that went out is on the list.
      const { pastFields } = await import('../lib/collected');
      const schema = JSON.parse((await transport.request({ type: 'GetTelemetrySchema' })).schema);
      const listed = pastFields(schema).map((f) => f.name);
      expect(Object.keys(sent).sort()).toEqual(['days', 'install_id']);
      for (const day of sent.days as Record<string, unknown>[]) for (const key of Object.keys(day)) expect(listed).toContain(`days.${key}`);
      const paths = stub.seen.map((s) => s.path);
      expect(paths.indexOf('/v1/telemetry')).toBeLessThan(paths.indexOf('/v1/telemetry/summary'));
      let past = '';
      for (let i = 0; i < 50 && past !== 'sent'; i++) {
        past = (await transport.request({ type: 'GetTelemetry' })).telemetry.past;
        if (past !== 'sent') await new Promise((r) => setTimeout(r, 200));
      }
      expect(past).toBe('sent');
      // Further rounds of sending do not repeat it.
      await new Promise((r) => setTimeout(r, 1500));
      expect(stub.summaries).toHaveLength(1);
    } finally {
      await core.stop();
    }
  }, 300_000);
});
