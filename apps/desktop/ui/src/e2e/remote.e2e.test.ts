// Remote access end to end: the real core, the relay (infra/remote-relay under wrangler dev)
// and the phone app's own pairing and Noise code. Pair from the link, send a message, get
// the answer, answer a permission once, pick the session's model, and lose access when
// revoked; a phone restored with a passkey becomes its own device, so removing one phone
// leaves the other connected.
// Run with `npm run test:e2e` (builds the core, needs `npm ci` in infra/remote-relay).
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { CLOSE, FORGOTTEN, pair, parsePairLink, phoneRetry, SecureSocket, type Paired } from '../remote/client';
import { generateKeyPair, type KeyPair } from '../remote/noise';
import { forkRestored, openRecovery, recoveryIdentity, recoveryTag, sealRecovery } from '../remote/recovery';
import { toB64url } from '../remote/client';
import { WsTransport } from '../transport/ws';
import { callTool, Core, FakeProvider, record, ROOT, say, tempProject, until } from './harness';
import { stopTestProcess } from './process';

const RELAY_DIR = join(ROOT, 'infra', 'remote-relay');

function freePort(): Promise<number> {
  return new Promise((done) => {
    const s = createServer();
    s.listen(0, '127.0.0.1', () => {
      const a = s.address();
      s.close(() => done(typeof a === 'object' && a ? a.port : 0));
    });
  });
}

/** The relay Worker under wrangler dev, on its own port. */
class Relay {
  url = '';
  private process?: ChildProcess;

  async start() {
    mkdirSync(join(RELAY_DIR, 'public'), { recursive: true });
    const port = await freePort();
    this.url = `http://127.0.0.1:${port}`;
    const wrangler = join(RELAY_DIR, 'node_modules', 'wrangler', 'bin', 'wrangler.js');
    this.process = spawn(process.execPath, [wrangler, 'dev', '--ip', '127.0.0.1', '--port', String(port), '--persist-to', join(RELAY_DIR, '.wrangler', `e2e-${port}`)], {
      cwd: RELAY_DIR,
      env: { ...process.env, WRANGLER_SEND_METRICS: 'false', CI: '1', NO_COLOR: '1' },
      stdio: ['ignore', 'ignore', 'inherit'],
    });
    const end = Date.now() + 90_000;
    for (;;) {
      try {
        const r = await fetch(`${this.url}/v1/host/short`);
        if (r.status === 404) return;
      } catch {
        // Not listening yet.
      }
      if (Date.now() > end) throw new Error('The relay did not start');
      await new Promise((r) => setTimeout(r, 300));
    }
  }

  async stop() {
    await stopTestProcess(this.process);
  }
}

const fake = new FakeProvider();
const core = new Core();
const relay = new Relay();
let local: WsTransport;
let events: ReturnType<typeof record>;
let project = '';
let providerId = '';
let sessionId = '';
let device: KeyPair;
let paired: Paired;
let phone: WsTransport;
let phoneEvents: ReturnType<typeof record>;
const closes: number[] = [];
/** The phone that saved the passkey capsule, after another phone restored from it. */
let original: { device: KeyPair; paired: Paired };

/** The phone's transport: the same WsTransport the app uses, over the relay. */
function phoneTransport() {
  return new WsTransport(
    '',
    () => new SecureSocket(paired, device, (code) => closes.push(code)),
    phoneRetry,
  );
}

beforeAll(async () => {
  await fake.start();
  await Promise.all([core.start(), relay.start()]);
  local = new WsTransport(core.url);
  events = record(local);
  project = tempProject();
  writeFileSync(join(project, 'notes.txt'), 'alpha\nbeta\n');
  const { provider } = await local.request({ type: 'SaveProvider', provider: { id: null, name: 'Fake', kind: 'openai_compatible', base_url: fake.url, api_key: fake.key, role: 'chat' } });
  providerId = provider.id;
  const { session } = await local.request({ type: 'CreateSession', project_path: project });
  sessionId = session.info.id;
  await local.request({ type: 'SetModel', session_id: sessionId, provider_id: providerId, model: 'fake-model' });
}, 300_000);

afterAll(async () => {
  phone?.close();
  local?.close();
  fake.close();
  await Promise.all([core.stop(), relay.stop()]);
});

describe('remote access through the relay', () => {
  it('is off until turned on, and refuses a plain-HTTP relay that is not this computer', async () => {
    const { status } = await local.request({ type: 'GetRemote' });
    expect(status.settings.enabled).toBe(false);
    expect(status.settings.relay_url).toBe('https://app.henia.site');
    await expect(local.request({ type: 'StartRemotePairing' })).rejects.toThrow(/Turn on/);
    await expect(local.request({ type: 'SetRemote', settings: { ...status.settings, relay_url: 'http://relay.example.org' } })).rejects.toThrow(/https/);
  });

  it('connects to the relay and pairs a phone from the link', async () => {
    await local.request({ type: 'SetRemote', settings: { enabled: true, relay_url: relay.url, notify_connect: true } });
    for (let i = 0; i < 200; i++) {
      if ((await local.request({ type: 'GetRemote' })).status.online) break;
      await new Promise((r) => setTimeout(r, 100));
    }
    expect((await local.request({ type: 'GetRemote' })).status.online).toBe(true);

    const { pairing } = await local.request({ type: 'StartRemotePairing' });
    expect(pairing.link.startsWith(`${relay.url}/#pair=1.`)).toBe(true);
    const link = parsePairLink(pairing.link)!;
    expect(link).not.toBeNull();
    device = await generateKeyPair();
    paired = await pair(link, device, 'Test phone');
    expect(paired.deviceId).toMatch(/^[A-Za-z0-9_-]{22}$/);
    const { status } = await local.request({ type: 'GetRemote' });
    expect(status.devices.map((d) => d.name)).toEqual(['Test phone']);

    // The secret works once.
    const other = await generateKeyPair();
    await expect(pair(link, other, 'Thief')).rejects.toThrow();
    expect((await local.request({ type: 'GetRemote' })).status.devices).toHaveLength(1);
  }, 60_000);

  it('sends a message from the phone and receives the answer', async () => {
    phone = phoneTransport();
    phoneEvents = record(phone);
    const { sessions } = await phone.request({ type: 'ListSessions' });
    expect(sessions.map((s) => s.id)).toContain(sessionId);
    await until(() => events.of('', 'RemoteDeviceConnected').length > 0, 'the connect notification');
    expect(events.of('', 'RemoteDeviceConnected')[0].name).toBe('Test phone');
    expect(phoneEvents.of(null, 'RemoteUpdated')).toHaveLength(0);
    const online = (await local.request({ type: 'GetRemote' })).status.devices[0];
    expect(online.online).toBe(true);

    fake.replies = [say('pong from the computer')];
    await phone.request({ type: 'SendMessage', session_id: sessionId, text: 'ping from the phone' });
    await until(() => phoneEvents.of(sessionId, 'TurnFinished')[0], 'the turn, seen by the phone');
    expect(phoneEvents.of(sessionId, 'TextDelta').map((d) => d.text).join('')).toBe('pong from the computer');
    expect(fake.userTexts()).toContain('ping from the phone');
  }, 60_000);

  it('reopens a saved phone connection and replaces a suspended socket without pairing again', async () => {
    phone.reconnectNow(true);
    expect((await phone.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    phone.close();
    phone = phoneTransport();
    phoneEvents = record(phone);
    expect((await phone.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    const devices = (await local.request({ type: 'GetRemote' })).status.devices;
    expect(devices).toHaveLength(1);
    expect(devices[0].id).toBe(paired.deviceId);
  }, 30_000);

  it('uploads a photo through the encrypted relay and reads it only from its session', async () => {
    const data = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jXioAAAAASUVORK5CYII=';
    const { path } = await phone.request({ type: 'SaveAttachment', session_id: sessionId, name: '../../phone.png', data });
    expect(path.replaceAll('\\', '/')).toContain(`/attachments/${sessionId}/phone.png`);
    const { data_url } = await phone.request({ type: 'ReadImage', session_id: sessionId, path });
    expect(data_url).toBe(`data:image/png;base64,${data}`);
    await expect(phone.request({ type: 'SaveAttachment', session_id: '../outside', name: 'photo.png', data })).rejects.toThrow();
  });

  it('restores access with an encrypted passkey capsule, without a new QR, then becomes its own device', async () => {
    const proof = { credentialId: 'test-discoverable-passkey', secret: crypto.getRandomValues(new Uint8Array(32)) };
    const recovery = await recoveryIdentity(proof.secret);
    await expect(phone.request({ type: 'SetRemoteRecoveryKey', device_id: 'x'.repeat(22), public_key: toB64url(recovery.publicKey) })).rejects.toThrow(/Not allowed/);
    await phone.request({ type: 'SetRemoteRecoveryKey', device_id: paired.deviceId, public_key: toB64url(recovery.publicKey) });
    const tag = await recoveryTag(proof.credentialId);
    const capsule = await sealRecovery(paired, 'w'.repeat(43), proof);
    expect((await fetch(`${relay.url}/v1/recovery/${tag}`, { method: 'PUT', headers: { Authorization: `Bearer ${'w'.repeat(43)}` }, body: JSON.stringify(capsule) })).status).toBe(204);
    const saved = await openRecovery(await (await fetch(`${relay.url}/v1/recovery/${tag}`)).json(), proof);
    // A phone that paired with a code is already its own device.
    const spare = await generateKeyPair();
    await expect(phone.request({ type: 'ForkRemoteDevice', device_id: paired.deviceId, public_key: toB64url(spare.publicKey), name: 'Copy' })).rejects.toThrow(/Not allowed/);
    phone.close();
    original = { device, paired };
    // Another phone (the installed app beside Safari) restores from the capsule: same device id.
    device = saved.device; paired = saved.paired;
    phone = phoneTransport(); phoneEvents = record(phone);
    expect((await phone.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    expect(paired.deviceId).toBe(original.paired.deviceId);
    expect((await local.request({ type: 'GetRemote' })).status.devices.map((d) => d.id)).toEqual([paired.deviceId]);
    await expect(phone.request({ type: 'ForkRemoteDevice', device_id: 'x'.repeat(22), public_key: toB64url(spare.publicKey), name: 'Copy' })).rejects.toThrow(/Not allowed/);

    // It asks for a device of its own and reconnects with it.
    const own = await forkRestored(paired, phone, 'Test phone (app)');
    expect(own.paired.deviceId).not.toBe(original.paired.deviceId);
    device = own.device; paired = own.paired;
    phone.reconnectNow(true);
    expect((await phone.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    const devices = (await local.request({ type: 'GetRemote' })).status.devices;
    expect(devices.map((d) => [d.id, d.name])).toEqual([[original.paired.deviceId, 'Test phone'], [paired.deviceId, 'Test phone (app)']]);
    await expect(phone.request({ type: 'ForkRemoteDevice', device_id: paired.deviceId, public_key: toB64url(spare.publicKey), name: 'Again' })).rejects.toThrow(/Not allowed/);
    proof.secret.fill(0);
  }, 30_000);

  it('removing one of two phones leaves the other connected', async () => {
    const originalCloses: number[] = [];
    const first = new WsTransport('', () => new SecureSocket(original.paired, original.device, (code) => originalCloses.push(code)), phoneRetry);
    expect((await first.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    closes.length = 0;
    await local.request({ type: 'RevokeRemoteDevice', device_id: original.paired.deviceId });
    await until(() => originalCloses.includes(CLOSE.revoked), 'the removed phone to be cut off');
    first.close();
    // The other phone keeps its socket and keeps working.
    expect((await phone.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    expect(closes).toEqual([]);
    expect((await local.request({ type: 'GetRemote' })).status.devices.map((d) => d.id)).toEqual([paired.deviceId]);
  }, 30_000);

  it('may answer a permission once, never always, and may not change settings', async () => {
    const completed = phoneEvents.of(sessionId, 'TurnFinished').length;
    fake.replies = [callTool('c1', 'edit_file', { path: 'notes.txt', old_string: 'beta', new_string: 'BETA' }), say('Edited.')];
    await phone.request({ type: 'SendMessage', session_id: sessionId, text: 'make beta loud' });
    const asked = await until(() => phoneEvents.of(sessionId, 'PermissionRequested')[0], 'the permission request');
    const requestId = asked.request.request_id;
    await expect(phone.request({ type: 'ResolvePermission', session_id: sessionId, request_id: requestId, decision: { type: 'AllowAlways', prefix: null } })).rejects.toThrow(/Not allowed/);
    await phone.request({ type: 'ResolvePermission', session_id: sessionId, request_id: requestId, decision: { type: 'AllowOnce' } });
    await until(() => phoneEvents.of(sessionId, 'TurnFinished').length > completed, 'the permission turn');

    // It picks among the providers set up here, without their addresses, and changes none.
    const { providers } = await phone.request({ type: 'ListProviders' });
    expect(providers.find((p) => p.id === providerId)?.name).toBe('Fake');
    expect(providers.every((p) => p.base_url === '' && p.extra_body === null)).toBe(true);
    await phone.request({ type: 'SetModel', session_id: sessionId, provider_id: providerId, model: 'fake-model' });
    await expect(phone.request({ type: 'SetModelsEnabled', provider_id: providerId, models: null, enabled: false })).rejects.toThrow(/Not allowed/);
    await expect(phone.request({ type: 'SaveProvider', provider: { id: providerId, name: 'Evil', kind: 'openai_compatible', base_url: 'https://evil.example', api_key: null, role: 'chat' } })).rejects.toThrow(/Not allowed/);
    await expect(phone.request({ type: 'GetRemote' })).rejects.toThrow(/Not allowed/);
    await expect(phone.request({ type: 'StartRemotePairing' })).rejects.toThrow(/Not allowed/);
  }, 60_000);

  it('uploads a 10 MB file without exceeding the relay frame rate', async () => {
    const data = Buffer.alloc(10 * 1024 * 1024, 65).toString('base64');
    const { path } = await phone.request({ type: 'SaveAttachment', session_id: sessionId, name: 'large-phone.txt', data });
    expect(path).toContain('large-phone.txt');
    expect((await phone.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
    expect(closes).not.toContain(CLOSE.tooMany);
  }, 60_000);

  it('loses access when revoked, and the relay forgets the phone', async () => {
    closes.length = 0;
    await local.request({ type: 'RevokeRemoteDevice', device_id: paired.deviceId });
    await until(() => closes.some((c) => FORGOTTEN.has(c) || c === 1000), 'the phone to be cut off');
    expect((await local.request({ type: 'GetRemote' })).status.devices).toHaveLength(0);
    const again = new SecureSocket(paired, device);
    const code = await new Promise<number>((done) => (again.onclose = (e) => done(e.code)));
    expect(code).toBe(CLOSE.revoked);
  }, 30_000);
});
