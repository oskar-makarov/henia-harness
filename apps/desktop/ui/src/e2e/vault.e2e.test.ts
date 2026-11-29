// Secrets and waits against the real core: a secret is kept, asked for once, put in when
// the command runs and hidden in everything the client gets; a wait shows its live state
// and ends on the user's cancel. Run with `npm run test:e2e`.
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { WsTransport } from '../transport/ws';
import { callTool, Core, FakeProvider, record, say, tempProject, until } from './harness';

const fake = new FakeProvider();
const core = new Core();
let t: WsTransport;
let events: ReturnType<typeof record>;
let project = '';
let providerId = '';
const VALUE = 'e2e-Secret/Value+42';

async function session() {
  const { session } = await t.request({ type: 'CreateSession', project_path: project });
  const id = session.info.id;
  await t.request({ type: 'SetModel', session_id: id, provider_id: providerId, model: 'fake-model' });
  await t.request({ type: 'SetPermissionMode', session_id: id, mode: 'full_access' });
  return id;
}

beforeAll(async () => {
  await fake.start();
  await core.start();
  t = new WsTransport(core.url);
  events = record(t);
  project = tempProject();
  const saved = await t.request({ type: 'SaveProvider', provider: { id: null, name: 'Fake', kind: 'openai_compatible', base_url: fake.url, api_key: fake.key, role: 'chat' } });
  providerId = saved.provider.id;
}, 300_000);

afterAll(async () => {
  t?.close();
  fake.close();
  await core.stop();
});

describe('secrets', () => {
  it('are listed without values, refused when too short, changed and deleted', async () => {
    await expect(t.request({ type: 'SaveSecret', secret: { id: null, name: 'SHORT', description: '', scope: { type: 'global' }, kind: 'text', value: 'abc', allowed_commands: [], allowed_domains: [] } })).rejects.toThrow(/at least 6/);
    await expect(t.request({ type: 'SaveSecret', secret: { id: null, name: '1BAD', description: '', scope: { type: 'global' }, kind: 'text', value: VALUE, allowed_commands: [], allowed_domains: [] } })).rejects.toThrow(/letters/);
    const { secrets } = await t.request({ type: 'SaveSecret', secret: { id: null, name: 'TEMP_TOKEN', description: 'For a while', scope: { type: 'global' }, kind: 'text', value: VALUE, allowed_commands: [' gh release ', ''], allowed_domains: ['https://GitHub.com/'] } });
    expect(JSON.stringify(secrets)).not.toContain(VALUE);
    const temp = secrets.find((s) => s.name === 'TEMP_TOKEN')!;
    expect(temp).toMatchObject({ has_value: true, allowed_commands: ['gh release'], allowed_domains: ['github.com'], last_used_at: null });
    const changed = await t.request({ type: 'SaveSecret', secret: { id: temp.id, name: 'TEMP_TOKEN', description: 'Renamed note', scope: { type: 'global' }, kind: 'text', value: null, allowed_commands: [], allowed_domains: [] } });
    expect(changed.secrets.find((s) => s.id === temp.id)?.description).toBe('Renamed note');
    const left = await t.request({ type: 'DeleteSecret', id: temp.id });
    expect(left.secrets.some((s) => s.id === temp.id)).toBe(false);
  });

  it('asks before the first use, goes into the command and never comes back to the client', async () => {
    await t.request({ type: 'SaveSecret', secret: { id: null, name: 'UPLOAD_TOKEN', description: 'Uploads', scope: { type: 'project', path: project }, kind: 'text', value: VALUE, allowed_commands: [], allowed_domains: [] } });
    const id = await session();
    fake.replies = [callTool('c1', 'shell', { command: 'echo "token={{secret:UPLOAD_TOKEN}}"' }), callTool('c2', 'list_secrets', {}), say('Done.')];
    await t.request({ type: 'SendMessage', session_id: id, text: 'upload' });
    const asked = await until(() => events.of(id, 'PermissionRequested')[0], 'the secret question');
    expect(asked.request.kind).toBe('secret');
    expect(asked.request.secret).toEqual({ names: ['UPLOAD_TOKEN'], outside_scope: false });
    await t.request({ type: 'ResolvePermission', session_id: id, request_id: asked.request.request_id, decision: { type: 'AllowAlways', prefix: null } });
    await until(() => events.of(id, 'TurnFinished')[0], 'the end of the turn');
    const results = events.of(id, 'ToolCallFinished').map((e) => JSON.stringify(e.result));
    expect(results[0]).toContain('token={{secret:UPLOAD_TOKEN}}');
    expect(results[1]).toContain('UPLOAD_TOKEN');
    const snapshot = await t.request({ type: 'GetSession', session_id: id });
    for (const text of [JSON.stringify(events.log), JSON.stringify(snapshot), JSON.stringify(fake.requests)]) expect(text).not.toContain(VALUE);
  });
});

describe('wait_for', () => {
  it('shows a live wait the user can cancel, and the agent goes on', async () => {
    const id = await session();
    fake.replies = [callTool('w1', 'wait_for', { conditions: [{ kind: 'file', path: 'never.txt', change: 'appears' }], timeout_seconds: 120 }), say('Fine, not waiting.')];
    await t.request({ type: 'SendMessage', session_id: id, text: 'wait for the file' });
    const started = await until(() => events.of(id, 'WaitUpdated')[0], 'the wait');
    expect(started.wait).toMatchObject({ state: 'waiting', all: false, background: false, timeout_ms: 120_000 });
    await t.request({ type: 'CancelToolWait', session_id: id, wait_id: started.wait.id });
    await until(() => events.of(id, 'TurnFinished')[0], 'the end of the turn');
    expect(events.of(id, 'WaitUpdated').at(-1)?.wait.state).toBe('cancelled');
    expect(JSON.stringify(events.of(id, 'ToolCallFinished')[0].result)).toContain('cancelled by the user');
  });
});
