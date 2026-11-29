// End to end flows of the UI against the real core: the first run over an API provider
// and over a CLI agent, model choice, Send now, subagents, and a limit wait that goes on
// by itself or on Resume now. Run with `npm run test:e2e`.
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';
import { WsTransport } from '../transport/ws';
import { callTool, Core, FakeProvider, record, say, slowSay, tempProject, until } from './harness';

const fake = new FakeProvider();
const core = new Core();
let t: WsTransport;
let events: ReturnType<typeof record>;
let providerId = '';
let project = '';

/** A new session on the fake provider in the given mode. */
async function session(mode: 'ask' | 'full_access' = 'ask') {
  const { session } = await t.request({ type: 'CreateSession', project_path: project });
  const id = session.info.id;
  await t.request({ type: 'SetModel', session_id: id, provider_id: providerId, model: 'fake-model' });
  if (mode !== 'ask') await t.request({ type: 'SetPermissionMode', session_id: id, mode });
  return id;
}

const finished = (id: string) => events.of(id, 'TurnFinished')[0];

beforeAll(async () => {
  await fake.start();
  await core.start();
  t = new WsTransport(core.url);
  events = record(t);
  project = tempProject();
  writeFileSync(join(project, 'notes.txt'), 'alpha\nbeta\ngamma\n');
}, 300_000);

afterAll(async () => {
  t?.close();
  fake.close();
  await core.stop();
});

describe('first run against the real core', () => {
  it('connects an API provider: a wrong key is refused, the right one lists models and a first turn runs', async () => {
    const { presets } = await t.request({ type: 'ListProviderPresets' });
    expect(presets.some((p) => p.kind === 'openai_compatible')).toBe(true);
    expect((await t.request({ type: 'DetectAgents' })).type).toBe('Agents');
    expect(Array.isArray((await t.request({ type: 'ImportInventory', project_path: project })).items)).toBe(true);

    const wrong = await t.request({ type: 'SaveProvider', provider: { id: null, name: 'Fake', kind: 'openai_compatible', base_url: fake.url, api_key: 'wrong-key', role: 'chat' } });
    providerId = wrong.provider.id;
    const refused = await t.request({ type: 'TestProvider', provider_id: providerId });
    expect(refused.ok).toBe(false);
    expect(refused.message).toMatch(/401|key/i);

    await t.request({ type: 'SaveProvider', provider: { id: providerId, name: 'Fake', kind: 'openai_compatible', base_url: fake.url, api_key: fake.key, role: 'chat' } });
    expect((await t.request({ type: 'TestProvider', provider_id: providerId })).ok).toBe(true);

    // Model choice: the catalog lists both, a model without tools can be switched off.
    await t.request({ type: 'RefreshModels', provider_id: providerId });
    const { catalog } = await t.request({ type: 'GetModelCatalog', provider_id: providerId });
    expect(catalog.models.map((m) => [m.info.id, m.info.supports_tools])).toEqual(expect.arrayContaining([['fake-model', true], ['fake-chat-only', false]]));
    await t.request({ type: 'SetModelsEnabled', provider_id: providerId, models: ['fake-chat-only'], enabled: false });
    const after = await t.request({ type: 'GetModelCatalog', provider_id: providerId });
    expect(after.catalog.models.find((m) => m.info.id === 'fake-chat-only')?.enabled).toBe(false);
    expect(after.catalog.models.find((m) => m.info.id === 'fake-model')?.enabled).toBe(true);

    fake.replies = [say('ready')];
    const id = await session();
    await t.request({ type: 'SendMessage', session_id: id, text: 'Reply with the single word: ready.' });
    await until(() => finished(id), 'the first turn');
    expect(finished(id).reason).toBe('finished');
    expect(events.of(id, 'TextDelta').map((d) => d.text).join('')).toBe('ready');
  }, 60_000);

  it('runs a first turn through a CLI agent over ACP', async () => {
    await t.request({ type: 'SaveCustomAgent', agent: { id: 'mock', name: 'Mock agent', command: Core.mockAgent(), args: [] } });
    const { session } = await t.request({ type: 'CreateSession', project_path: project, agent_id: 'mock' });
    const id = session.info.id;
    expect(session.info.engine.kind).toBe('agent');
    // The agent starts in the background; its options arrive with the second update.
    await until(() => events.of(id, 'SessionUpdated').length >= 2, 'the agent to start');
    await t.request({ type: 'SendMessage', session_id: id, text: 'hello' });
    await until(() => finished(id), 'the agent turn');
    expect(finished(id).reason).toBe('finished');
    expect(events.of(id, 'TextDelta').length).toBeGreaterThan(0);
  }, 60_000);
});

describe('sessions against the real core', () => {
  it('Send now puts a queued message into the running work', async () => {
    fake.replies = [slowSay(['one ', 'two ', 'three ', 'four ', 'five ', 'six'], 400), say('Stopped counting.'), say('Ok.')];
    const id = await session();
    await t.request({ type: 'SendMessage', session_id: id, text: 'Count slowly' });
    await until(() => events.of(id, 'TextDelta').length > 0, 'the agent to start talking');
    const queued = await t.request({ type: 'SendMessage', session_id: id, text: 'Stop counting' });
    expect(queued.queue_id).not.toBeNull();
    await until(() => events.of(id, 'InputQueued').find((q) => q.text === 'Stop counting'), 'the message to be queued');
    await t.request({ type: 'SendNow', session_id: id, queue_id: queued.queue_id! });
    await until(() => events.of(id, 'InputSentNow').find((e) => e.queue_id === queued.queue_id), 'the message to be sent now');
    await until(() => fake.userTexts().includes('Stop counting'), 'the provider to get the message');
    await until(() => finished(id), 'the end of the turn');
  }, 60_000);

  it('hands a task to a subagent, which shows as a child session of the turn', async () => {
    fake.replies = [callTool('d1', 'delegate', { mode: 'subagent', tasks: [{ task: 'Count the lines of notes.txt and report the number.', title: 'Count lines' }] }),
      say('notes.txt has 3 lines.'),
      say('The subagent counted 3 lines.')];
    const id = await session('full_access');
    await t.request({ type: 'SendMessage', session_id: id, text: 'Ask a subagent to count the lines' });
    await until(() => finished(id), 'the parent turn', 45_000);
    const child = await until(() => events.log.map((x) => x.e).find((e) => e.type === 'SessionUpdated' && e.session.parent_id === id), 'a child session');
    expect(child.type === 'SessionUpdated' && child.session.kind).toBe('subagent');
    expect(child.type === 'SessionUpdated' && child.session.parent_call_id).toBe('d1');
    const { sessions } = await t.request({ type: 'ListSessions' });
    expect(sessions.some((s) => s.parent_id === id)).toBe(true);
  }, 60_000);

  // Limits that reset within a minute are retried inside the provider client; a later
  // reset pauses the turn, so this one waits a little over a minute.
  it('pauses on a provider limit and goes on by itself once it resets', async () => {
    await t.request({ type: 'SetLimitSettings', settings: { auto_continue: true, max_wait_minutes: 60, max_attempts: 6 } });
    fake.replies = [{ status: 429, body: '{"error":"daily limit reached"}', headers: { 'x-ratelimit-reset-requests': String(Date.now() + 61_000) } }, say('Back again.')];
    const id = await session();
    await t.request({ type: 'SendMessage', session_id: id, text: 'Go on' });
    const paused = await until(() => events.of(id, 'TurnPaused')[0], 'the pause');
    expect(paused.wait.kind).toBe('reset');
    expect(paused.wait.message).toContain('daily limit reached');
    const resumed = await until(() => events.of(id, 'TurnResumed')[0], 'the turn to go on', 100_000);
    expect(resumed.manual).toBe(false);
    await until(() => finished(id), 'the end of the turn');
    expect(finished(id).reason).toBe('finished');
  }, 150_000);

  it('Resume now continues a long limit wait at once', async () => {
    fake.replies = [{ status: 429, body: '{"error":"daily limit reached"}', headers: { 'x-ratelimit-reset-requests': String(Date.now() + 2 * 3_600_000) } }, say('Continued.')];
    const id = await session();
    await t.request({ type: 'SendMessage', session_id: id, text: 'Go on' });
    await until(() => events.of(id, 'TurnPaused')[0], 'the pause');
    await t.request({ type: 'ContinueNow', session_id: id });
    const resumed = await until(() => events.of(id, 'TurnResumed')[0], 'the turn to go on');
    expect(resumed.manual).toBe(true);
    await until(() => finished(id), 'the end of the turn');
  }, 60_000);
});

describe('tasks and rename against the real core', () => {
  it('renames a session and keeps the title the user gave', async () => {
    fake.replies = [say('ok')];
    const id = await session('full_access');
    await t.request({ type: 'RenameSession', session_id: id, title: '  Weekly report  ' });
    await t.request({ type: 'SendMessage', session_id: id, text: 'this first message makes no title now' });
    await until(() => finished(id), 'the turn');
    const { session: s } = await t.request({ type: 'GetSession', session_id: id });
    expect([s.info.title, s.info.title_by_user]).toEqual(['Weekly report', true]);
  }, 60_000);

  it('archives, restores, deletes with undo, and purges a session with its subsession', async () => {
    const id = await session();
    const { session: child } = await t.request({ type: 'CreateSession', project_path: project, parent_id: id });
    const listed = async () => (await t.request({ type: 'ListSessions' })).sessions;

    await t.request({ type: 'ArchiveSession', session_id: id });
    expect((await listed()).filter((s) => s.id === id || s.id === child.info.id).every((s) => s.archived_at)).toBe(true);
    await t.request({ type: 'UnarchiveSession', session_id: child.info.id });
    expect((await listed()).find((s) => s.id === id)?.archived_at ?? null).toBeNull();

    const { preview } = await t.request({ type: 'PreviewDeleteSession', session_id: id });
    expect([preview.subsessions, preview.unmerged.length, preview.blocked]).toEqual([1, 0, null]);
    const { undo_until } = await t.request({ type: 'DeleteSession', session_id: id, force: false });
    expect(undo_until).toBeGreaterThan(Date.now());
    expect((await listed()).some((s) => s.id === id || s.id === child.info.id)).toBe(false);
    await t.request({ type: 'UndoDeleteSession', session_id: id });
    expect((await listed()).filter((s) => s.id === id || s.id === child.info.id)).toHaveLength(2);

    await t.request({ type: 'DeleteSession', session_id: id, force: false });
    // Purged when the undo window ends: the child goes with it.
    const exists = () => t.request({ type: 'GetSession', session_id: child.info.id }).then(() => true, () => false);
    const end = Date.now() + 30_000;
    while (await exists()) {
      if (Date.now() > end) throw new Error('Timed out waiting for the purge');
      await new Promise((r) => setTimeout(r, 250));
    }
    await expect(t.request({ type: 'UndoDeleteSession', session_id: id })).rejects.toThrow();
  }, 60_000);

  it('runs a task whose first engine has no balance on the next engine of its chain', async () => {
    fake.replies = [{ status: 402, body: '{"error":"insufficient credits"}' }];
    const id = await session('full_access');
    const { schedule } = await t.request({
      type: 'CreateSchedule',
      schedule: {
        session_id: id,
        name: 'Balance check',
        prompt: 'Say done.',
        at: Date.now(),
        delay_minutes: null,
        every_minutes: null,
        max_runs: null,
        expires_at: null,
        kind: { type: 'once' },
        chain: [{ kind: 'henia', provider_id: providerId, model: 'fake-model' }, { kind: 'agent', agent_id: 'mock', model: null }],
      },
    });
    const handoff = await until(() => events.of(id, 'EngineHandoff')[0], 'the switch to the next engine');
    expect([handoff.handoff.reason, handoff.handoff.cause, handoff.handoff.to_engine]).toEqual(['chain', 'balance', 'agent:mock']);
    // The agent never saw the conversation: it gets the handoff package.
    expect(handoff.handoff.package).toContain('Say done.');
    const notice = await until(() => events.of('', 'TaskNotice').find((n) => n.notice.schedule_id === schedule.id), 'the task notice');
    expect(notice.notice.outcome).toBe('finished');
    const { schedules } = await t.request({ type: 'ListSchedules', session_id: null });
    const run = schedules.find((x) => x.id === schedule.id)!.history.at(-1)!;
    expect([run.outcome, run.switches[0]?.cause]).toEqual(['finished', 'balance']);
  }, 90_000);
});

describe('budget against the real core', () => {
  /** An answer that reports its tokens, so the session's use is known. */
  const counted = (text: string) => ({
    stream: [
      { choices: [{ index: 0, delta: { content: text } }] },
      { choices: [{ index: 0, delta: {}, finish_reason: 'stop' }] },
      { choices: [], usage: { prompt_tokens: 50, completion_tokens: 5, total_tokens: 55 } },
    ],
  });

  it('asks before a request goes over the session budget, and goes on once allowed', async () => {
    fake.replies = [counted('first'), counted('a title'), counted('second'), counted('third')];
    const id = await session('full_access');
    const set = await t.request({ type: 'SetBudgetPolicy', session_id: id, policy: { max_usd: null, max_tokens: 40, near_percent: 80, near_limit: 'notify' } });
    expect([set.own, set.policy.max_tokens]).toEqual([true, 40]);
    await t.request({ type: 'SendMessage', session_id: id, text: 'one' });
    await until(() => finished(id), 'the first turn');
    const { report } = await t.request({ type: 'GetBudget', session_id: id });
    // Every counted request of the session, a title request included, is in its use.
    expect(report.over).toBe(true);
    expect(report.tokens % 55).toBe(0);
    expect(report.line).toContain(`used ${report.tokens} of its 40 tokens`);

    await t.request({ type: 'SendMessage', session_id: id, text: 'two' });
    const asked = await until(() => events.of(id, 'PermissionRequested').find((e) => e.request.kind === 'budget'), 'the budget question');
    expect(asked.request.command).toBe('40 tokens');
    expect(events.of(id, 'BudgetNotice').some((n) => n.notice.kind === 'budget_reached')).toBe(true);
    await t.request({ type: 'ResolvePermission', session_id: id, request_id: asked.request.request_id, decision: { type: 'AllowOnce' } });
    await until(() => events.of(id, 'TurnFinished').length >= 2, 'the second turn');
    expect(events.of(id, 'TurnFinished')[1].reason).toBe('finished');
  }, 60_000);
});

describe('core commands the window shows since 0.1.43', () => {
  it('keeps auto-continue of one session apart from the global setting', async () => {
    const id = await session();
    for (const value of [false, true, null]) {
      await t.request({ type: 'SetSessionAutoContinue', session_id: id, auto_continue: value });
      const { session: got } = await t.request({ type: 'GetSession', session_id: id });
      expect(got.info.auto_continue).toBe(value);
      await until(() => events.of(id, 'SessionUpdated').find((e) => e.session.auto_continue === value), `auto_continue ${value} in an update`);
    }
  });

  it('shows what an isolated copy changed before it is applied', async () => {
    const parent = await session();
    const { session: child } = await t.request({ type: 'CreateIsolatedSubsession', parent_id: parent, target: null, carry_changes: false });
    const copy = child.info.project_path;
    writeFileSync(join(copy, 'notes.txt'), 'alpha\nbeta\ngamma\ndelta\n');
    writeFileSync(join(copy, 'added.txt'), 'new\n');
    const { workspaces } = await t.request({ type: 'ListWorkspaces', session_id: parent });
    const ws = workspaces.find((w) => w.workspace.session_id === child.info.id);
    expect(ws).toBeTruthy();
    const { diff } = await t.request({ type: 'GetWorkspaceDiff', workspace_id: ws!.workspace.id });
    expect(diff.files.map((f) => [f.path, f.change]).sort()).toEqual([['added.txt', 'added'], ['notes.txt', 'modified']]);
    expect(diff.patch).toContain('+delta');
    await expect(t.request({ type: 'GetWorkspaceDiff', workspace_id: 'no-such-copy' })).rejects.toThrow();
  }, 60_000);

  it('saves a kind of subagent of the user own and keeps the built-in ones', async () => {
    const kind = { name: ' e2e-tester ', description: 'Writes tests', instructions: 'Run them.', target: { kind: 'inherit' as const }, tools: ['read_file'], read_only: true, builtin: true };
    await t.request({ type: 'SaveAgentType', agent_type: kind });
    const { types } = await t.request({ type: 'ListAgentTypes' });
    expect(types.find((a) => a.name === 'e2e-tester')).toEqual({ ...kind, name: 'e2e-tester', builtin: false });
    const builtin = types.find((a) => a.builtin)!;
    await expect(t.request({ type: 'SaveAgentType', agent_type: { ...kind, name: builtin.name } })).rejects.toThrow('built-in');
    await expect(t.request({ type: 'SaveAgentType', agent_type: { ...kind, name: '  ' } })).rejects.toThrow('needs a name');
  });

  it('lists comparisons and refuses to pick in one that is not there', async () => {
    const { groups } = await t.request({ type: 'ListCompares' });
    expect(Array.isArray(groups)).toBe(true);
    await expect(t.request({ type: 'PickCompare', group_id: 'no-such-group', session_id: 'x' })).rejects.toThrow('no longer exists');
  });
});
