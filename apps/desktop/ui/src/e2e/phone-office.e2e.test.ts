// Real Noise phone -> local Worker -> root core -> owned Office proxy -> Python -> Office core.
// Uses existing target/debug binaries. Run only this file with --mode e2e; no Cargo build.
import { spawn, type ChildProcess } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { createInterface } from 'node:readline';
import { createHash, randomUUID } from 'node:crypto';
import { expect, it } from 'vitest';
import { expectAnswer, type Answer, type Command, type Event, type ResponseData, type ServerMessage } from '../protocol/types';
import { pair, parsePairLink, phoneRetry, SecureSocket } from '../remote/client';
import { generateKeyPair } from '../remote/noise';
import { WsTransport } from '../transport/ws';
import { FakeProvider, record, ROOT, say, slowSay, until } from './harness';
import { stopTestProcess } from './process';

const pause = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

async function freePort() {
  const server = createServer();
  await new Promise<void>((resolve) => server.listen(0, '127.0.0.1', resolve));
  const address = server.address();
  await new Promise<void>((resolve, reject) => server.close((error) => error ? reject(error) : resolve()));
  if (!address || typeof address === 'string') throw new Error('No private test port');
  return address.port;
}

function startup(child: ChildProcess): Promise<{ port: number; token?: string }> {
  return new Promise((resolve, reject) => {
    const lines = createInterface({ input: child.stdout! });
    const timer = setTimeout(() => finish(new Error('Owned test process startup timed out')), 40_000);
    const exited = (code: number | null) => finish(new Error(`Owned test process exited before startup (${code})`));
    function finish(error?: Error, value?: { port: number; token?: string }) {
      clearTimeout(timer);
      lines.close();
      child.removeListener('error', finish);
      child.removeListener('exit', exited);
      if (error) reject(error); else resolve(value!);
    }
    child.once('error', finish);
    child.once('exit', exited);
    lines.once('line', (line) => {
      try {
        const value = JSON.parse(line) as { port: number; token?: string };
        if (!Number.isInteger(value.port) || value.port <= 0) throw new Error('Invalid startup handshake');
        finish(undefined, value);
      } catch (error) { finish(error as Error); }
    });
  });
}

/** A desktop or phone's channel. Only matching outer cid events can settle its requests. */
let innerRequestId = 0;
class OfficeChannel {
  readonly sentIds = new Set<number>();
  private hello = false;
  readonly closed: number[] = [];
  readonly events: { sessionId: string; event: Event }[] = [];
  private pending = new Map<number, { resolve: (value: ResponseData | null) => void; reject: (error: Error) => void }>();
  private unsubscribe: () => void;

  constructor(readonly owner: WsTransport, readonly spaceId: string, readonly cid: string) {
    this.unsubscribe = owner.subscribe((_id, event) => {
      if ((event.type !== 'SpaceCoreMessage' && event.type !== 'SpaceCoreClosed') || event.space_id !== spaceId || event.connection_id !== cid) return;
      if (event.type === 'SpaceCoreClosed') {
        this.closed.push(event.code);
        for (const pending of this.pending.values()) pending.reject(new Error('Office channel closed'));
        return;
      }
      const message = JSON.parse(event.data) as ServerMessage;
      if (message.kind === 'hello') this.hello = true;
      else if (message.kind === 'response') {
        const pending = this.pending.get(message.id);
        if (message.error) pending?.reject(new Error(message.error)); else pending?.resolve(message.result);
      } else if (message.kind === 'event') this.events.push({ sessionId: message.session_id, event: message.event });
    });
  }

  async open() {
    await this.owner.request({ type: 'OpenSpaceRuntime', space_id: this.spaceId, connection_id: this.cid });
    await until(() => this.hello, 'the owned Office channel hello');
  }

  async request<C extends Command>(command: C): Promise<Answer<C>> {
    const id = ++innerRequestId;
    this.sentIds.add(id);
    let timer: ReturnType<typeof setTimeout> | undefined;
    const answer = new Promise<ResponseData | null>((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      timer = setTimeout(() => reject(new Error(`Office ${command.type} timed out`)), 30_000);
    });
    try {
      const [, result] = await Promise.all([
        this.owner.request({ type: 'SpaceCoreSend', space_id: this.spaceId, connection_id: this.cid, data: JSON.stringify({ id, command }) }),
        answer,
      ]);
      return expectAnswer(command, result);
    } finally {
      clearTimeout(timer);
      this.pending.delete(id);
    }
  }

  dispose() { this.unsubscribe(); }
}

it('keeps paired phones inside their owned Office channels while desktop work survives phone disconnect', async () => {
  const temp = mkdtempSync(join(tmpdir(), 'henia-phone-office-'));
  const children: ChildProcess[] = [];
  const transports: WsTransport[] = [];
  const channels: OfficeChannel[] = [];
  const fake = new FakeProvider();
  const updateProjects = new Map<number, { id: number; name: string }>();
  let newProject = false;
  let nextProjectId = 2;
  const platform = createServer((req, res) => {
    res.setHeader('Content-Type', 'application/json');
    if (req.url === '/api/projects' && req.method === 'POST') {
      let body = '';
      req.on('data', chunk => { body += chunk; });
      req.on('end', () => {
        const { name } = JSON.parse(body) as { name: string };
        if (!/^henia-update-[a-f0-9]{32}$/.test(name)) { res.writeHead(400); res.end('{}'); return; }
        const project = { id: nextProjectId++, name };
        updateProjects.set(project.id, project);
        res.end(JSON.stringify(project));
      });
    }
    else if (req.method === 'DELETE' && req.url?.startsWith('/api/projects/')) {
      const id = Number(req.url.split('/').at(-1)?.split('?')[0]);
      if (!updateProjects.delete(id)) { res.writeHead(403); res.end('{}'); return; }
      res.writeHead(204); res.end();
    }
    else if (req.url === '/api/projects') res.end(JSON.stringify([{ id: 1, name: 'alpha' }, ...(newProject ? [{ id: 8000, name: 'beta' }] : []), ...updateProjects.values()]));
    else if (req.url === '/api/stands') res.end('[]');
    else if (req.url === '/api/sessions') res.end(JSON.stringify([{ id: 7, project: 'alpha', cwd: '/projects/alpha', tool: 'claude', title: 'Private fixture history', started: 10, last: 20 }]));
    else { res.setHeader('Content-Type', 'text/html'); res.end('<title>Owned Office test origin</title>'); }
  });
  let admin: WsTransport | undefined;
  let spaceId: string | undefined;
  const child = (exe: string, args: string[], env: NodeJS.ProcessEnv = process.env, cwd = temp) => {
    const process = spawn(exe, args, { cwd, env, windowsHide: true, stdio: ['ignore', 'pipe', 'inherit'] });
    children.push(process);
    return process;
  };
  const channel = (owner: WsTransport, cid: string) => {
    const value = new OfficeChannel(owner, spaceId!, cid);
    channels.push(value);
    return value;
  };
  try {
    const coreExe = join(process.env.CARGO_TARGET_DIR ?? join(ROOT, 'target'), 'debug', process.platform === 'win32' ? 'henia-core.exe' : 'henia-core');
    if (!existsSync(coreExe)) throw new Error(`Build the parent core first: ${coreExe}`);
    const office = join(temp, 'office');
    const project = join(office, 'projects', 'alpha');
    mkdirSync(project, { recursive: true });
    writeFileSync(join(project, 'README.md'), '# Owned Office file fixture');
    writeFileSync(join(project, '.env'), 'API_TOKEN=s3cret\r\n');
    const ownedExe = join(office, basename(coreExe));
    copyFileSync(coreExe, ownedExe);
    for (const file of ['office_server.py', 'office_bridge.py']) copyFileSync(join(ROOT, 'crates', 'henia-core', 'src', file), join(office, file));
    await fake.start();
    await new Promise<void>((resolve) => platform.listen(0, '127.0.0.1', resolve));
    const address = platform.address();
    if (!address || typeof address === 'string') throw new Error('No private Office origin');
    const origin = `http://127.0.0.1:${address.port}`;
    const python = process.env.HENIA_TEST_PYTHON ?? (process.platform === 'win32' ? 'python' : 'python3');
    const bridge = child(python, ['-B', join(office, 'office_server.py'), '--root', office, '--token-file', join(office, 'token'), '--origin', origin, '--port', '0', '--core', ownedExe, '--data-dir', join(office, 'data')]);
    const runtimeUrl = `http://127.0.0.1:${(await startup(bridge)).port}`;
    const runtimeToken = readFileSync(join(office, 'token'), 'utf8').trim();
    const started = await fetch(runtimeUrl + '/rpc', { method: 'POST', headers: { Authorization: `Bearer ${runtimeToken}`, 'Content-Type': 'application/json' }, body: JSON.stringify({ op: 'start_core', executable: ownedExe, data_dir: join(office, 'data') }) }).then((response) => response.json());
    expect(started.result?.running).toBe(true);
    const root = child(ownedExe, ['serve', '--port', '0'], { ...process.env, HENIA_DATA_DIR: join(temp, 'root-data'), VENICE_API_KEY: '' });
    const hello = await startup(root);
    if (!hello.token) throw new Error('Root core returned no admin token');
    admin = new WsTransport(`ws://127.0.0.1:${hello.port}/ws?token=${hello.token}`);
    transports.push(admin);
    const rootEvents = record(admin);

    const relayDir = join(ROOT, 'infra', 'remote-relay');
    const relayPort = await freePort();
    const relayUrl = `http://127.0.0.1:${relayPort}`;
    const relay = child(process.execPath, [join(relayDir, 'node_modules', 'wrangler', 'bin', 'wrangler.js'), 'dev', '--ip', '127.0.0.1', '--port', String(relayPort), '--persist-to', join(temp, 'worker')], { ...process.env, WRANGLER_SEND_METRICS: 'false', WRANGLER_LOG_PATH: join(temp, 'wrangler.log'), CI: '1', NO_COLOR: '1' }, relayDir);
    let relayError: Error | undefined;
    relay.once('error', (error) => { relayError = error; });
    const relayDeadline = Date.now() + 90_000;
    for (;;) {
      if (relayError) throw relayError;
      if (relay.exitCode !== null || relay.signalCode !== null) throw new Error('Private Worker exited');
      const ready = await fetch(`${relayUrl}/v1/host/short`, { signal: AbortSignal.timeout(2000) }).then((r) => r.status === 404).catch(() => false);
      if (ready) break;
      if (Date.now() > relayDeadline) throw new Error('Private Worker startup timed out');
      await pause(200);
    }

    const saved = await admin.request({ type: 'SaveSpace', space: { id: '', name: 'Owned phone Office', adapter: 'web_platform', url: origin, connected: false, error: null, projects: [], engines: [], policy: { production_branch: 'main', demo_branch: 'demo', notes: '' } } });
    spaceId = saved.space.id;
    await admin.request({ type: 'OpenSpace', space_id: spaceId });
    await admin.request({ type: 'RefreshSpace', space_id: spaceId });
    const connected = await admin.request({ type: 'ConnectSpaceRuntime', space_id: spaceId, url: runtimeUrl, token: runtimeToken });
    expect(connected.space.projects[0].path.replaceAll('\\', '/')).toBe(project.replaceAll('\\', '/'));
    const files = await admin.request({ type: 'SpaceFiles', space_id: spaceId, project_path: project, path: '', read: false });
    expect(JSON.parse(files.data)).toMatchObject({ scope: 1, files: [{ name: 'README.md', is_dir: false }] });
    const textFile = await admin.request({ type: 'SpaceFiles', space_id: spaceId, project_path: project, path: 'README.md', read: true });
    expect(JSON.parse(textFile.data)).toEqual({ scope: 1, data: '# Owned Office file fixture' });
    // Manual editing: dotfiles are listed and read only by the editor (scope 2), a save needs the current
    // hash and keeps the file's line endings, and keys, .git and paths outside the project stay closed.
    const owner = admin, editSpace = saved.space.id;
    const edit = async (action: string, path: string, extra: { data?: string; expected_hash?: string; create?: boolean } = {}) => JSON.parse((await owner.request({ type: 'SpaceEdit', space_id: editSpace, project_path: project, action, path, data: extra.data ?? null, expected_hash: extra.expected_hash ?? null, create: extra.create ?? false })).data);
    expect((await edit('list', '')).files).toEqual([{ name: '.env', is_dir: false }, { name: 'README.md', is_dir: false }]);
    const env = await edit('read', '.env');
    expect(env).toMatchObject({ scope: 2, data: 'API_TOKEN=s3cret\n', eol: 'crlf' });
    const saved1 = await edit('write', '.env', { data: 'API_TOKEN=changed\nNEW=1\n', expected_hash: env.hash });
    expect(readFileSync(join(project, '.env'), 'utf8')).toBe('API_TOKEN=changed\r\nNEW=1\r\n');
    expect(saved1.hash).toBe(createHash('sha256').update('API_TOKEN=changed\r\nNEW=1\r\n').digest('hex'));
    const stale = await edit('write', '.env', { data: 'API_TOKEN=lost\n', expected_hash: env.hash }).catch((error: unknown) => String(error));
    expect(stale).toMatch(/read it again/);
    expect(stale).not.toMatch(/s3cret|API_TOKEN|NEW=1/);
    await edit('write', 'config/app.env', { data: 'A=1\n', create: true });
    expect(readFileSync(join(project, 'config', 'app.env'), 'utf8')).toBe('A=1\n');
    await edit('mkdir', 'logs/old');
    expect(existsSync(join(project, 'logs', 'old'))).toBe(true);
    for (const path of ['../escape.txt', '.git/config', 'server.pem', 'id_rsa']) await expect(edit('write', path, { data: 'x', create: true })).rejects.toThrow();
    expect(existsSync(join(project, '.git'))).toBe(false);
    const sharedCid = randomUUID();
    const desktop = channel(admin, sharedCid);
    const otherDesktop = channel(admin, randomUUID());
    await desktop.open();
    await otherDesktop.open();
    const { provider } = await desktop.request({ type: 'SaveProvider', provider: { id: null, name: 'Office fake', kind: 'openai_compatible', base_url: fake.url, api_key: fake.key, role: 'chat' } });
    const { session } = await desktop.request({ type: 'CreateSession', project_path: project });
    const sessionId = session.info.id;
    const beta = join(project, '..', 'beta');
    mkdirSync(beta);
    newProject = true;
    const refreshed = await admin.request({ type: 'RefreshSpaceProjects', space_id: spaceId });
    expect(refreshed.space.projects.find(p => p.name === 'beta')?.path.replaceAll('\\', '/')).toBe(beta.replaceAll('\\', '/'));
    expect(refreshed.space.policy).toEqual(connected.space.policy);
    expect((await desktop.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
    expect(desktop.closed).toHaveLength(0);
    expect(otherDesktop.closed).toHaveLength(0);
    await desktop.request({ type: 'SetModel', session_id: sessionId, provider_id: provider.id, model: 'fake-model' });
    await admin.request({ type: 'SetRemote', settings: { enabled: true, relay_url: relayUrl, notify_connect: true } });
    for (let attempt = 0; !(await admin.request({ type: 'GetRemote' })).status.online; attempt++) {
      if (attempt >= 200) throw new Error('The owned root core did not connect to its Worker');
      await pause(100);
    }
    const pairedPhone = async (name: string) => {
      const { pairing } = await admin!.request({ type: 'StartRemotePairing' });
      const link = parsePairLink(pairing.link);
      if (!link) throw new Error('Invalid private pairing link');
      const device = await generateKeyPair();
      const paired = await pair(link, device, name);
      const transport = new WsTransport('', () => new SecureSocket(paired, device), phoneRetry);
      transports.push(transport);
      await transport.request({ type: 'ListSessions' });
      return transport;
    };
    const phone = await pairedPhone('Office phone');
    const phoneEvents = record(phone);
    const secondPhone = await pairedPhone('Other Office phone');
    const secondPhoneEvents = record(secondPhone);
    const listed = await phone.request({ type: 'ListSpaces' });
    expect(listed.spaces.map((space) => space.id)).toContain(spaceId);
    expect(JSON.stringify(listed)).not.toContain(runtimeToken);
    expect((await phone.request({ type: 'OpenSpace', space_id: spaceId })).space.id).toBe(spaceId);
    expect((await phone.request({ type: 'RefreshSpace', space_id: spaceId })).space.connected).toBe(true);
    expect((await phone.request({ type: 'ListSpaceSessions', space_id: spaceId })).sessions[0].title).toBe('Private fixture history');

    // Identical external cid must create a distinct internal socket, leaving desktop live.
    const mobile = channel(phone, sharedCid);
    const otherMobile = channel(secondPhone, randomUUID());
    await mobile.open();
    await otherMobile.open();
    expect((await desktop.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
    expect(desktop.closed).toHaveLength(0);
    expect((await mobile.request({ type: 'ListSessions' })).sessions.map((s) => s.id)).toContain(sessionId);
    expect((await mobile.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
    // The access mode is the one setting of a workspace session a phone may change.
    await mobile.request({ type: 'SetPermissionMode', session_id: sessionId, mode: 'auto' });
    expect((await desktop.request({ type: 'GetSession', session_id: sessionId })).session.info.permission_mode).toBe('auto');
    await mobile.request({ type: 'SetPermissionMode', session_id: sessionId, mode: 'ask' });

    for (const command of [
      { type: 'ListProviders' },
      { type: 'SetRemoteRecoveryKey', device_id: 'x'.repeat(22), public_key: 'x'.repeat(43) },
      { type: 'ResolvePermission', session_id: sessionId, request_id: 'no-rule-may-be-written', decision: { type: 'AllowAlways', prefix: null } },
      { type: 'ListSpaces' },
    ] satisfies Command[]) {
      await expect(phone.request({ type: 'SpaceCoreSend', space_id: spaceId, connection_id: sharedCid, data: JSON.stringify({ id: 900, command }) })).rejects.toThrow(/Not allowed/);
    }
    await expect(phone.request({ type: 'SpaceCoreSend', space_id: spaceId, connection_id: otherDesktop.cid, data: JSON.stringify({ id: 901, command: { type: 'GetSession', session_id: sessionId } }) })).rejects.toThrow(/another connection/);
    await expect(phone.request({ type: 'CloseSpaceRuntime', space_id: spaceId, connection_id: otherDesktop.cid })).rejects.toThrow(/another connection/);
    await expect(secondPhone.request({ type: 'CloseSpaceRuntime', space_id: spaceId, connection_id: sharedCid })).rejects.toThrow(/another connection/);
    expect((await otherDesktop.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);

    fake.replies = [say('Office answer through the paired phone')];
    await mobile.request({ type: 'SendMessage', session_id: sessionId, text: 'Phone reaches the existing Office session' });
    await until(() => mobile.events.some((e) => e.sessionId === sessionId && e.event.type === 'TurnFinished'), 'Office turn over the phone-owned channel');
    expect(JSON.stringify((await mobile.request({ type: 'GetSession', session_id: sessionId })).session.messages)).toContain('Office answer through the paired phone');
    expect(fake.userTexts()).toContain('Phone reaches the existing Office session');
    const page = (await mobile.request({ type: 'GetSessionPage', session_id: sessionId, cursor: null })).page;
    expect(page.session.messages.some(message => message.text.includes('Office answer through the paired phone'))).toBe(true);
    const { session: largeSession } = await desktop.request({ type: 'CreateSession', project_path: project });
    await desktop.request({ type: 'SetModel', session_id: largeSession.info.id, provider_id: provider.id, model: 'fake-model' });
    const finishedBeforeLarge = mobile.events.filter(event => event.event.type === 'TurnFinished').length;
    const largeAnswer = 'large fixture answer '.repeat(16_000);
    fake.replies = [say(largeAnswer)];
    await mobile.request({ type: 'SendMessage', session_id: largeSession.info.id, text: 'Exercise paged content over the owned phone channel' });
    await until(() => mobile.events.filter(event => event.event.type === 'TurnFinished').length > finishedBeforeLarge, 'the oversized fixture answer');
    const largePage = (await mobile.request({ type: 'GetSessionPage', session_id: largeSession.info.id, cursor: null })).page;
    const deferred = largePage.deferred_messages[0];
    expect(deferred?.kind).toBe('message');
    const chunks: Buffer[] = [];
    let offset = 0;
    for (;;) {
      const { content } = await mobile.request({ type: 'GetSessionContent', session_id: largeSession.info.id, revision: largePage.revision, content_id: deferred.id, offset });
      const chunk = Buffer.from(content.data_base64, 'base64');
      chunks.push(chunk); offset += chunk.length;
      if (content.next_offset === null) break;
      expect(content.next_offset).toBe(offset);
    }
    const bytes = Buffer.concat(chunks);
    expect(chunks.length).toBeGreaterThan(1);
    expect(bytes.length).toBe(deferred.bytes);
    expect(createHash('sha256').update(bytes).digest('hex')).toBe(deferred.sha256);
    expect(JSON.parse(bytes.toString('utf8')).text).toBe(largeAnswer);
    await otherMobile.request({ type: 'ListSessions' });
    for (const [events, owned] of [[phoneEvents, mobile], [secondPhoneEvents, otherMobile]] as const) {
      const messages = events.of(null, 'SpaceCoreMessage');
      expect(messages.length).toBeGreaterThan(0);
      expect(messages.every((e) => e.space_id === spaceId && e.connection_id === owned.cid)).toBe(true);
      // CID filtering alone cannot detect leaked desktop replies with the same external cid.
      for (const event of messages) {
        const message = JSON.parse(event.data) as ServerMessage;
        if (message.kind === 'response') expect(owned.sentIds.has(message.id)).toBe(true);
      }
      expect(events.of(null, 'SpaceFrame')).toHaveLength(0);
      expect(events.of(null, 'SpaceTerminalData')).toHaveLength(0);
      expect(events.of(null, 'SpaceTerminalClosed')).toHaveLength(0);
      expect(JSON.stringify(events.log)).not.toContain(runtimeToken);
    }

    await phone.request({ type: 'CloseSpaceRuntime', space_id: spaceId, connection_id: sharedCid });
    await until(() => mobile.closed.length === 1, 'only the phone-owned Office socket to close');
    expect((await desktop.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
    expect(desktop.closed).toHaveLength(0);
    expect(otherMobile.closed).toHaveLength(0);
    mobile.dispose();
    const reopened = channel(phone, sharedCid);
    await reopened.open();
    const finished = desktop.events.filter((e) => e.sessionId === sessionId && e.event.type === 'TurnFinished').length;
    const rootClosed = rootEvents.of(null, 'SpaceCoreClosed').length;
    fake.replies = [slowSay(['Still running. ', 'Finished after phone disconnect.'], 600)];
    await reopened.request({ type: 'SendMessage', session_id: sessionId, text: 'Keep Office work running after phone disconnect' });
    await until(() => desktop.events.some((e) => e.sessionId === sessionId && e.event.type === 'TextDelta' && e.event.text.includes('Still running.')), 'Office work before phone disconnect');
    phone.close();
    await until(() => rootEvents.of(null, 'SpaceCoreClosed').length > rootClosed, 'disconnect cleanup of the phone-owned socket');
    await until(() => desktop.events.filter((e) => e.sessionId === sessionId && e.event.type === 'TurnFinished').length > finished, 'Office completion while the phone is disconnected');
    const afterDisconnect = (await desktop.request({ type: 'GetSession', session_id: sessionId })).session;
    expect(afterDisconnect.info.state).toBe('done');
    expect(JSON.stringify(afterDisconnect.messages)).toContain('Finished after phone disconnect.');
    expect(desktop.closed).toHaveLength(0);
    expect(otherDesktop.closed).toHaveLength(0);
    expect((await otherMobile.request({ type: 'GetSession', session_id: sessionId })).session.info.id).toBe(sessionId);
  } catch (error) {
    console.error('Phone Office scenario failed before cleanup:', error);
    throw error;
  } finally {
    // Cleanup touches only this fixture's profile, sockets, processes and temp tree.
    try {
      if (admin?.state === 'open' && spaceId) {
        for (let attempt = 0; ; attempt++) {
          const { update } = await admin!.request({ type: 'GetSpaceRuntimeUpdate', space_id: spaceId! });
          if (update.state !== 'checking') break;
          expect(attempt, 'The fixture update job did not finish its owned cleanup').toBeLessThan(300);
          await pause(100);
        }
        let timer: ReturnType<typeof setTimeout> | undefined;
        try {
          await Promise.race([
            admin.request({ type: 'CloseSpace', space_id: spaceId }),
            new Promise<never>((_resolve, reject) => { timer = setTimeout(() => reject(new Error('Owned browser cleanup timed out')), 40000); }),
          ]);
        } finally { clearTimeout(timer); }
      }
    } finally {
      for (const channel of channels) channel.dispose();
      for (const transport of transports) transport.close();
      fake.close();
      platform.closeAllConnections();
      await new Promise<void>((resolve) => platform.close(() => resolve()));
      await Promise.all(children.reverse().map(stopTestProcess));
      rmSync(temp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
      expect(updateProjects.size).toBe(0);
    }
  }
}, 240_000);
