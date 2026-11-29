// Usage data and long-term memory end to end: the UI's own logic (lib/privacy, lib/memory)
// talks to the real core, which sends to a stand-in telemetry server and signs in to a
// stand-in GAIM over OAuth. Run with `npm run test:e2e`.
import { createServer, type IncomingMessage, type Server, type ServerResponse } from 'node:http';
import { afterAll, beforeAll, describe, expect, it, vi } from 'vitest';
import { Core, tempProject, until } from './harness';

/** Records every request; answers as the update server does. */
class TelemetryServer {
  base = '';
  requests: { path: string; body: string }[] = [];
  private server: Server = createServer((req, res) => {
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', () => {
      this.requests.push({ path: req.url ?? '', body });
      res.writeHead(204).end();
    });
  });
  start = () => listen(this.server).then((base) => void (this.base = base));
  close = () => this.server.close();
}

/** GAIM as Henia sees it, as in the core's tests/memory.rs: OAuth with PKCE and the memory tools. */
class Gaim {
  base = '';
  token = '';
  calls: string[] = [];
  private server: Server = createServer((req, res) => void this.answer(req, res));
  start = () => listen(this.server).then((base) => void (this.base = base));
  close = () => this.server.close();

  private async answer(req: IncomingMessage, res: ServerResponse) {
    const url = new URL(req.url ?? '/', this.base);
    let body = '';
    for await (const chunk of req) body += chunk;
    const json = (value: unknown, status = 200) => res.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
    if (url.pathname === '/.well-known/oauth-protected-resource') return json({ resource: `${this.base}/mcp`, authorization_servers: [this.base], scopes_supported: ['memory.read', 'memory.write'] });
    if (url.pathname === '/.well-known/oauth-authorization-server') {
      return json({ issuer: this.base, authorization_endpoint: `${this.base}/oauth/authorize`, token_endpoint: `${this.base}/oauth/token`, registration_endpoint: `${this.base}/oauth/register`, code_challenge_methods_supported: ['S256'], token_endpoint_auth_methods_supported: ['none'] });
    }
    if (url.pathname === '/oauth/register') return json({ client_id: 'henia' });
    if (url.pathname === '/oauth/authorize') return res.writeHead(302, { Location: `${url.searchParams.get('redirect_uri')}?code=code-1&state=${url.searchParams.get('state')}` }).end();
    if (url.pathname === '/oauth/token') {
      this.token = 'memory-access-token-1';
      return json({ access_token: this.token, refresh_token: 'memory-refresh-1' });
    }
    if (url.pathname === '/mcp') {
      if (!this.token || req.headers.authorization !== `Bearer ${this.token}`) {
        return res.writeHead(401, { 'WWW-Authenticate': `Bearer resource_metadata="${this.base}/.well-known/oauth-protected-resource"` }).end();
      }
      const message = JSON.parse(body || '{}') as { id?: number; method?: string; params?: { name?: string } };
      if (message.id === undefined) return res.writeHead(202).end();
      const tool = (name: string) => ({ name, description: name, inputSchema: { type: 'object' } });
      const result =
        message.method === 'initialize' ? { protocolVersion: '2025-06-18', capabilities: { tools: {} }, serverInfo: { name: 'gaim', version: '1' } }
        : message.method === 'tools/list' ? { tools: ['memory_search', 'memory_get', 'memory_save', 'memory_update'].map(tool) }
        : message.method === 'tools/call' ? (this.calls.push(message.params?.name ?? ''), { content: [{ type: 'text', text: 'done' }] })
        : { resources: [], prompts: [] };
      return json({ jsonrpc: '2.0', id: message.id, result });
    }
    res.writeHead(404).end();
  }
}

function listen(server: Server): Promise<string> {
  return new Promise((done) =>
    server.listen(0, '127.0.0.1', () => {
      const a = server.address();
      done(`http://127.0.0.1:${typeof a === 'object' && a ? a.port : 0}`);
    }),
  );
}

const telemetry = new TelemetryServer();
const gaim = new Gaim();

/** A fresh core, and the UI's modules connected to it the way the app connects. */
async function connect() {
  const core = new Core({ HENIA_TELEMETRY_BASE: telemetry.base, HENIA_TELEMETRY_EVERY_MS: '300', HENIA_MEMORY_URL: `${gaim.base}/mcp`, HENIA_NO_BROWSER: '1' });
  await core.start();
  vi.resetModules();
  (globalThis as { location?: { search: string } }).location = { search: `?core=${encodeURIComponent(core.url)}` };
  const privacy = await import('../lib/privacy');
  const memory = await import('../lib/memory');
  const { transport } = await import('../transport');
  return { core, privacy, memory, transport };
}

const SHOWN = { step: 'welcome', action: 'shown' } as const;

beforeAll(async () => {
  await telemetry.start();
  await gaim.start();
}, 60_000);

afterAll(() => {
  telemetry.close();
  gaim.close();
});

describe('the question about usage data against the real core', () => {
  it('after No thanks the core keeps nothing and the telemetry server gets no request at all', async () => {
    const { core, privacy, transport } = await connect();
    try {
      telemetry.requests = [];
      expect((await privacy.usePrivacy.getState().load())?.consent).toBe('unset');
      // Before the answer the UI sends nothing, so the welcome step leaves no trace.
      privacy.track('onboarding_step', SHOWN);
      await privacy.answer(false);
      expect(privacy.usePrivacy.getState().status).toMatchObject({ consent: 'off', install_id: null, pending: 0 });
      privacy.track('onboarding_step', { step: 'privacy', action: 'next' });
      privacy.feature('theme_switch');
      privacy.setContext({ locale: 'en', channel: 'stable', theme: 'dark', close_to_tray: true, auto_update: true });
      await new Promise((r) => setTimeout(r, 2000));
      const { sent } = await transport.request({ type: 'GetTelemetrySent' });
      expect(sent).toEqual({ pending: [], batches: [] });
      expect(telemetry.requests).toEqual([]);
    } finally {
      await core.stop();
    }
  }, 300_000);

  it('after Share the core sends the first-run events in a batch with a random id', async () => {
    const { core, privacy, transport } = await connect();
    try {
      telemetry.requests = [];
      await privacy.usePrivacy.getState().load();
      await privacy.answer(true);
      const id = privacy.usePrivacy.getState().status?.install_id;
      expect(id).toMatch(/^[0-9a-f-]{36}$/);
      privacy.track('onboarding_step', { step: 'privacy', action: 'next' });
      privacy.track('onboarding_done', { seconds: 42, path_cli: false, path_api: true, imported_mcp: 0, imported_skills: 0, memory: false });
      privacy.feature('theme_switch');
      const batch = await until(() => telemetry.requests.find((r) => r.path.endsWith('/v1/telemetry')), 'a batch at the telemetry server', 20_000);
      const body = JSON.parse(batch.body) as { install_id: string; events: { name: string; props: Record<string, unknown> }[] };
      expect(body.install_id).toBe(id);
      expect(body.events.map((e) => e.name)).toEqual(expect.arrayContaining(['onboarding_step', 'onboarding_done', 'feature']));
      // The log of what was sent holds the body exactly as it went out.
      const { sent } = await transport.request({ type: 'GetTelemetrySent' });
      expect(sent.batches.map((b) => b.body)).toContain(batch.body);
    } finally {
      await core.stop();
    }
  }, 300_000);
});

describe('long-term memory against a stand-in GAIM', () => {
  it('connects over OAuth, adds its block to the system prompt and disconnects', async () => {
    const { core, memory, transport } = await connect();
    try {
      const store = memory.useMemory.getState();
      expect((await store.load())?.state).toBe('off');
      await store.enable();
      const signing = memory.useMemory.getState().status!;
      expect(signing.state).toBe('signing_in');
      // The browser's part: open the sign-in page, which comes back to the core.
      await fetch(signing.sign_in_url!);
      const on = await until(() => (memory.useMemory.getState().status?.state === 'connected' ? memory.useMemory.getState().status : null), 'memory connected', 20_000);
      expect(on.tools.map((t) => t.name)).toEqual(expect.arrayContaining(['memory_search', 'memory_save']));

      const project = tempProject();
      const { session } = await transport.request({ type: 'CreateSession', project_path: project });
      const blocks = async () => (await transport.request({ type: 'GetSystemPrompt', session_id: session.info.id })).prompt.blocks;
      expect((await blocks()).find((b) => b.id === 'memory')?.text).toBe(on.prompt);
      await memory.useMemory.getState().setInPrompt(false);
      expect((await blocks()).some((b) => b.id === 'memory')).toBe(false);
      await memory.useMemory.getState().setInPrompt(true);
      await memory.useMemory.getState().setPrompt('Save the release dates.');
      expect((await blocks()).find((b) => b.id === 'memory')?.text).toBe('Save the release dates.');

      await memory.useMemory.getState().disable();
      expect(memory.useMemory.getState().status?.state).toBe('off');
      expect((await blocks()).some((b) => b.id === 'memory')).toBe(false);
    } finally {
      await core.stop();
    }
  }, 300_000);
});
