// End to end: the real core (henia-core serve) against a scripted OpenAI-compatible server,
// driven through the UI transport and reducer. Run with `npm run test:e2e` (builds the core).
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { createServer, type Server } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import type { Event } from '../protocol/types';
import { fromSnapshot, reduce, type FeedItem, type SessionState } from '../state/reducer';
import { WsTransport } from '../transport/ws';
import { Core } from './harness';


/** Replies of the fake provider, one per chat request, as SSE data lines. */
const chunk = (delta: object) => `data: ${JSON.stringify({ choices: [{ index: 0, delta }] })}`;
const finish = (reason: string) => `data: ${JSON.stringify({ choices: [{ index: 0, delta: {}, finish_reason: reason }] })}`;
const usage = `data: ${JSON.stringify({ choices: [], usage: { prompt_tokens: 120, completion_tokens: 12, total_tokens: 132 } })}`;
const REPLIES = [
  [
    chunk({ content: 'I will make the second line loud.' }),
    chunk({ tool_calls: [{ index: 0, id: 'call-1', type: 'function', function: { name: 'edit_file', arguments: JSON.stringify({ path: 'notes.txt', old_string: 'beta', new_string: 'BETA' }) } }] }),
    finish('tool_calls'),
    usage,
  ],
  ['Done. ', 'The second ', 'line is ', 'loud now.'].map((content) => chunk({ content })).concat([finish('stop'), usage]),
];

let fake: Server;
let fakeUrl = '';
const core = new Core();
let coreUrl = '';
const temp: string[] = [];

function startFake(): Promise<void> {
  let next = 0;
  fake = createServer((req, res) => {
    if (req.url?.endsWith('/models')) {
      res.setHeader('Content-Type', 'application/json');
      res.end(JSON.stringify({ data: [{ id: 'fake-model', context_length: 32000, model_spec: { capabilities: { supportsFunctionCalling: true } } }] }));
      return;
    }
    req.resume();
    req.on('end', async () => {
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      for (const line of REPLIES[Math.min(next, REPLIES.length - 1)]) {
        res.write(`${line}\n\n`);
        await new Promise((r) => setTimeout(r, 20));
      }
      next++;
      res.end('data: [DONE]\n\n');
    });
  });
  return new Promise((done) =>
    fake.listen(0, '127.0.0.1', () => {
      const address = fake.address();
      fakeUrl = `http://127.0.0.1:${typeof address === 'object' && address ? address.port : 0}/v1`;
      done();
    }),
  );
}

async function startCore() {
  await core.start();
  coreUrl = core.url;
}

/** Keeps one session in sync with the core, the way the store does. */
function follow(t: WsTransport, sessionId: string, initial: SessionState) {
  const box = { state: initial };
  t.subscribe((id, e: Event) => {
    if (id === sessionId) box.state = reduce(box.state, e, Date.now());
  });
  return box;
}

async function until<T>(read: () => T | undefined | null | false, what: string, ms = 20_000): Promise<T> {
  const end = Date.now() + ms;
  for (;;) {
    const value = read();
    if (value) return value;
    if (Date.now() > end) throw new Error(`Timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 25));
  }
}

const of = <T extends FeedItem['type']>(st: SessionState, type: T) => st.items.filter((i) => i.type === type) as Extract<FeedItem, { type: T }>[];

beforeAll(async () => {
  await startFake();
  await startCore();
  // The first build of the core takes a few minutes; a core that fails to start fails at once.
}, 300_000);

afterAll(async () => {
  await core.stop();
  fake?.close();
  for (const dir of temp) rmSync(dir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
});

describe('UI against the real core', () => {
  it('runs a turn with a permission request, a diff and a summary, and redraws it after reconnecting', async () => {
    const project = mkdtempSync(join(tmpdir(), 'henia-project-'));
    temp.push(project);
    writeFileSync(join(project, 'notes.txt'), 'alpha\nbeta\ngamma\n');

    const t = new WsTransport(coreUrl);
    const { provider } = await t.request({ type: 'SaveProvider', provider: { id: null, name: 'Fake', kind: 'openai_compatible', base_url: fakeUrl, api_key: 'test-key', role: 'chat' } });
    expect(provider.has_api_key).toBe(true);
    expect((await t.request({ type: 'TestProvider', provider_id: provider.id })).ok).toBe(true);
    const { models } = await t.request({ type: 'ListModels', provider_id: provider.id });
    expect(models.map((m) => [m.id, m.supports_tools])).toEqual([['fake-model', true]]);

    const created = await t.request({ type: 'CreateSession', project_path: project });
    const id = created.session.info.id;
    const live = follow(t, id, fromSnapshot(created.session));
    await t.request({ type: 'SetModel', session_id: id, provider_id: provider.id, model: 'fake-model' });
    expect(await t.request({ type: 'SendMessage', session_id: id, text: 'Shout the second line' })).toEqual({ type: 'MessageAccepted', queue_id: null });

    const asked = await until(() => of(live.state, 'permission').find((p) => p.decision === null), 'a permission request');
    expect(asked.request).toMatchObject({ kind: 'edit', path: 'notes.txt', tool: 'edit_file' });
    expect(live.state.summary.state).toBe('waiting_for_user');
    expect(readFileSync(join(project, 'notes.txt'), 'utf8')).toBe('alpha\nbeta\ngamma\n');
    await t.request({ type: 'ResolvePermission', session_id: id, request_id: asked.id, decision: { type: 'AllowOnce' } });

    const turn = await until(() => of(live.state, 'turn')[0], 'the end of the turn');
    expect(turn).toMatchObject({ reason: 'finished', tool_calls: 1, files: 1, added: 1, removed: 1 });
    expect(turn.usage.prompt_tokens).toBe(240);
    expect(readFileSync(join(project, 'notes.txt'), 'utf8')).toBe('alpha\nBETA\ngamma\n');
    expect(live.state.changes.map((c) => [c.path, c.added, c.removed])).toEqual([['notes.txt', 1, 1]]);
    expect(of(live.state, 'assistant').map((m) => m.text)).toEqual(['I will make the second line loud.', 'Done. The second line is loud now.']);
    expect(of(live.state, 'tools')[0].calls[0]).toMatchObject({ view: 'edit', title: 'notes.txt', is_error: false, result: { kind: 'diff' } });
    expect(of(live.state, 'permission')[0].decision).toBe('allow_once');
    expect(live.state.busy).toBe(false);

    // A new connection sees the same session from the snapshot alone.
    t.close();
    const again = new WsTransport(coreUrl);
    const { session } = await again.request({ type: 'GetSession', session_id: id });
    const redrawn = fromSnapshot(session);
    const shape = (st: SessionState) => st.items.map((i) => (i.type === 'assistant' ? `assistant:${i.text}` : i.type));
    expect(shape(redrawn)).toEqual(shape(live.state));
    expect(of(redrawn, 'turn')[0]).toMatchObject({ files: 1, added: 1, removed: 1, tool_calls: 1 });
    expect(redrawn.changes).toEqual(live.state.changes);
    again.close();
  }, 60_000);

  it('reports a failed command as an error and keeps the connection', async () => {
    const t = new WsTransport(coreUrl);
    await expect(t.request({ type: 'GetSession', session_id: 'missing' })).rejects.toThrow('This session does not exist.');
    expect((await t.request({ type: 'ListSessions' })).type).toBe('Sessions');
    t.close();
  });
});
