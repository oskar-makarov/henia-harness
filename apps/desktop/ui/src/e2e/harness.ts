// What the end to end tests share: the real core, a scripted OpenAI-compatible provider
// and helpers to watch sessions the way the UI does.
import { execFileSync, spawn, type ChildProcess } from 'node:child_process';
import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import type { Event } from '../protocol/types';
import { WsTransport } from '../transport/ws';
import { stopTestProcess } from './process';

export const ROOT = resolve(__dirname, '../../../../..');
const exe = (name: string) => join(process.env.CARGO_TARGET_DIR ?? join(ROOT, 'target'), 'debug', process.platform === 'win32' ? `${name}.exe` : name);

/** One answer of the fake provider: a stream of deltas, or an HTTP error. */
export type Reply = { stream: object[]; gap?: number } | { status: number; body: string; headers?: Record<string, string> };

const delta = (d: object) => ({ choices: [{ index: 0, delta: d }] });
export const say = (text: string, gap = 20): Reply => ({ stream: [delta({ content: text }), { choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }], gap });
export const slowSay = (parts: string[], gap: number): Reply => ({ stream: [...parts.map((content) => delta({ content })), { choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] }], gap });
export const callTool = (id: string, name: string, args: object): Reply => ({
  stream: [delta({ tool_calls: [{ index: 0, id, type: 'function', function: { name, arguments: JSON.stringify(args) } }] }), { choices: [{ index: 0, delta: {}, finish_reason: 'tool_calls' }] }],
});

/** A provider that answers chat requests from a script, in order, and keeps what it was sent. */
export class FakeProvider {
  url = '';
  key = 'test-key';
  replies: Reply[] = [];
  requests: { messages: { role: string; content: unknown }[] }[] = [];
  private server: Server = createServer((req, res) => {
    if (req.url?.endsWith('/models')) {
      if (req.headers.authorization !== `Bearer ${this.key}`) {
        res.writeHead(401, { 'Content-Type': 'application/json' });
        res.end('{"error":{"message":"invalid api key"}}');
        return;
      }
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify({ data: [
        { id: 'fake-model', context_length: 32000, model_spec: { capabilities: { supportsFunctionCalling: true } } },
        { id: 'fake-chat-only', context_length: 8000, model_spec: { capabilities: { supportsFunctionCalling: false } } },
      ] }));
      return;
    }
    let body = '';
    req.on('data', (c) => (body += c));
    req.on('end', async () => {
      try {
        this.requests.push(JSON.parse(body));
      } catch {
        this.requests.push({ messages: [] });
      }
      const reply = this.replies.shift() ?? say('Ok.');
      if ('status' in reply) {
        res.writeHead(reply.status, { 'Content-Type': 'application/json', ...reply.headers });
        res.end(reply.body);
        return;
      }
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      for (const data of reply.stream) {
        res.write(`data: ${JSON.stringify(data)}\n\n`);
        await new Promise((r) => setTimeout(r, reply.gap ?? 20));
      }
      res.write(`data: ${JSON.stringify({ choices: [], usage: { prompt_tokens: 100, completion_tokens: 10, total_tokens: 110 } })}\n\n`);
      res.end('data: [DONE]\n\n');
    });
  });

  start(): Promise<void> {
    return new Promise((done) =>
      this.server.listen(0, '127.0.0.1', () => {
        const a = this.server.address();
        this.url = `http://127.0.0.1:${typeof a === 'object' && a ? a.port : 0}/v1`;
        done();
      }),
    );
  }

  close() {
    this.server.close();
  }

  /** The text of every user message the provider was sent, in order. */
  userTexts(): string[] {
    return this.requests.flatMap((r) => r.messages.filter((m) => m.role === 'user').map((m) => (typeof m.content === 'string' ? m.content : JSON.stringify(m.content))));
  }
}

/** The core, built and started with its own data folder. */
export class Core {
  url = '';
  data = mkdtempSync(join(tmpdir(), 'henia-e2e-data-'));
  private process?: ChildProcess;

  /** `env`: more variables for the core, such as the address of a stand-in server. */
  constructor(private readonly env: Record<string, string> = {}) {}

  async start() {
    if (!process.env.HENIA_E2E_CORE) execFileSync('cargo', ['build', '-p', 'henia-core', '--bins', '--quiet'], { cwd: ROOT, stdio: 'inherit' });
    const path = process.env.HENIA_E2E_CORE ?? exe('henia-core');
    if (!existsSync(path)) throw new Error(`henia-core was built but is not at ${path}. Is CARGO_TARGET_DIR the same for cargo and this test?`);
    const child = spawn(path, ['serve'], { env: { ...process.env, HENIA_DATA_DIR: this.data, VENICE_API_KEY: '', ...this.env }, stdio: ['ignore', 'pipe', 'inherit'] });
    this.process = child;
    // A core that cannot start fails the test at once, not after the hook's timeout.
    const line = await new Promise<string>((done, fail) => {
      child.once('error', (e) => fail(new Error(`henia-core did not start: ${e.message}`)));
      child.once('exit', (code) => fail(new Error(`henia-core exited with ${code} before it listened`)));
      createInterface({ input: child.stdout! }).once('line', done);
    });
    const { port, token } = JSON.parse(line) as { port: number; token: string };
    this.url = `ws://127.0.0.1:${port}/ws?token=${token}`;
  }

  /** The scripted ACP agent of the core's own tests. */
  static mockAgent() {
    return exe('mock_acp');
  }

  async stop() {
    // Windows keeps the database locked until the process is gone.
    await stopTestProcess(this.process);
    rmSync(this.data, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

/** Every event of every session, in order, as the UI receives them. */
export function record(t: WsTransport) {
  const log: { id: string; e: Event }[] = [];
  t.subscribe((id, e) => log.push({ id, e }));
  return {
    log,
    of: <T extends Event['type']>(id: string | null, type: T) => log.filter((x) => (id === null || x.id === id) && x.e.type === type).map((x) => x.e as Extract<Event, { type: T }>),
  };
}

export async function until<T>(read: () => T | undefined | null | false, what: string, ms = 30_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = read();
    if (value) return value;
    if (Date.now() > end) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 25));
  }
}

export function tempProject() {
  return mkdtempSync(join(tmpdir(), 'henia-e2e-project-'));
}
