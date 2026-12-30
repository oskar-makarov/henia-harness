import { beforeAll, beforeEach, expect, it, vi } from 'vitest';
import type { SessionInfo, SessionSnapshot } from '../protocol/types';
import type { AgentInfo } from '@protocol/AgentInfo';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession } from './reducer';

vi.mock('../transport', () => ({ remoteClient: false, isDesktop: false, transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() } }));
vi.mock('../lib/spaceClient', async (original) => ({ ...await original<typeof import('../lib/spaceClient')>(), spaceClient: 'office', tellSpaceHost: vi.fn() }));

let useApp: typeof import('./store').useApp;
let request: ReturnType<typeof vi.fn>;
const data = new Map<string, string>();
const agent = (id: string, status: AgentInfo['status'] = 'ready'): AgentInfo => ({ id, status, name: id, executable: id, version: '1', acp: 'adapter', launch: id, install_command: null, login_hint: null, can_sign_in: false });
const info: SessionInfo = { ...MAIN_SESSION, id: 'office-new', title: 'New', project_path: '/projects/alpha', state: 'idle', permission_mode: 'ask', provider_id: null, model: null, model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1 };
const snapshot = (summary = info): SessionSnapshot => ({ info: summary, messages: [], streaming: null, history: [], queued: [], forks: [], plan: [], pending_permission: null });

beforeAll(async () => {
  vi.stubGlobal('localStorage', { getItem: (k: string) => data.get(k) ?? null, setItem: (k: string, v: string) => data.set(k, v), removeItem: (k: string) => data.delete(k) });
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener: vi.fn() }));
  ({ useApp } = await import('./store'));
  request = vi.mocked((await import('../transport')).transport.request);
});

beforeEach(() => {
  data.clear(); request.mockReset();
  useApp.setState({ projects: ['/projects/alpha'], projectPath: '/projects/alpha', activeId: null, summaries: [], sessions: {}, externalSessions: {}, defaultMode: 'ask', defaultModel: { provider_id: 'venice', model: 'unused' }, toast: null });
  request.mockImplementation(async (command: { type: string }) => command.type === 'DetectAgents' ? { agents: [agent('claude-acp'), agent('codex-acp')] } : command.type === 'CreateSession' ? { session: snapshot() } : command.type === 'GetSessionPage' ? { page: { session: snapshot(), entries: [], message_order: [], checkpoints: [], deferred_messages: [], snapshot_ref: null, cursor: null, revision: 'fixture' } } : command.type === 'ListSessionModels' ? { models: [] } : { type: 'Ok' });
});

it('the ordinary office new-session button chooses a ready CLI instead of an unconfigured provider', async () => {
  await useApp.getState().newSession();
  expect(request).toHaveBeenCalledWith(expect.objectContaining({ type: 'CreateSession', agent_id: 'claude-acp', project_path: '/projects/alpha' }));
  expect(request.mock.calls.some(([c]) => c.type === 'SetModel')).toBe(false);
});

it('keeps the last CLI choice for the next office session', async () => {
  data.set('henia.space.lastAgent', JSON.stringify('codex-acp'));
  await useApp.getState().newSession();
  expect(request).toHaveBeenCalledWith(expect.objectContaining({ type: 'CreateSession', agent_id: 'codex-acp' }));
});

it('follows the active office CLI before a stale saved choice', async () => {
  const current = { ...info, id: 'active', engine: { ...info.engine, kind: 'agent' as const, agent_id: 'claude-acp' } };
  useApp.setState({ activeId: current.id, sessions: { [current.id]: emptySession(current) } });
  data.set('henia.space.lastAgent', JSON.stringify('codex-acp'));
  await useApp.getState().newSession();
  expect(request).toHaveBeenCalledWith(expect.objectContaining({ type: 'CreateSession', agent_id: 'claude-acp' }));
});

it('reports no ready CLI without creating a broken provider session', async () => {
  request.mockResolvedValue({ agents: [] });
  expect(await useApp.getState().newSession()).toBeNull();
  expect(request.mock.calls.some(([c]) => c.type === 'CreateSession')).toBe(false);
  expect(useApp.getState().toast).toBeTruthy();
});

it('opens an external conversation as a normal loaded Henia session', async () => {
  const session = snapshot();
  session.messages = [{ id: 'old-user', role: 'user', text: 'Original question', reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false }];
  session.history = [{ at: 1, event: { type: 'InputDelivered', queue_id: null, message: session.messages[0] } }];
  request.mockImplementation(async (c: { type: string }) => c.type === 'DetectAgents' ? { agents: [agent('claude-acp')] } : { session });
  await useApp.getState().openExternalSession('/projects/alpha', 'claude', 'native-id', 'Original');
  expect(request).toHaveBeenCalledWith({ type: 'OpenExternalSession', project_path: '/projects/alpha', agent_id: 'claude-acp', external_id: 'native-id', title: 'Original' });
  expect(useApp.getState().activeId).toBe(info.id);
  expect(useApp.getState().sessions[info.id].items).toContainEqual(expect.objectContaining({ type: 'user', text: 'Original question' }));
  expect(useApp.getState().externalSessions['native-id']).toBe(info.id);
});

it('reports acceptance only after the core acknowledges normal and immediate office sends', async () => {
  useApp.setState({ activeId: info.id, sessions: { [info.id]: emptySession(info) } });
  let accept!: (value: unknown) => void;
  request.mockImplementationOnce(() => new Promise((resolve) => { accept = resolve; }));
  const normal = useApp.getState().send('Keep my draft');
  let finished = false;
  void normal.then(() => { finished = true; });
  await Promise.resolve();
  expect(finished).toBe(false);
  accept({ type: 'MessageAccepted', queue_id: null });
  await expect(normal).resolves.toBe(true);
  request.mockRejectedValueOnce(new Error('offline'));
  await expect(useApp.getState().sendTextNow('Keep this draft too')).resolves.toBe(false);
  expect(useApp.getState().toast).toBeTruthy();
  expect(request).toHaveBeenLastCalledWith(expect.objectContaining({ type: 'SendMessage', delivery: 'now' }), { timeoutMs: 30_000 });
});

it('keeps idle agent text before the next user when reopening an Office snapshot', async () => {
  const session = snapshot({ ...info, state: 'done' });
  const message = (id: string, role: 'assistant' | 'user', text: string) => ({ id, role, text, reasoning: '', tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false });
  const old = message('idle-answer', 'assistant', 'Waiting for your decision.');
  const user = message('next-user', 'user', 'Fix the tests.');
  const answer = message('next-answer', 'assistant', 'Starting with the tests.');
  session.messages = [old, user, answer];
  session.history = [
    { at: 100, event: { type: 'MessageStarted', message_id: old.id } },
    { at: 200, event: { type: 'InputDelivered', queue_id: null, message: user } },
    { at: 300, event: { type: 'MessageStarted', message_id: answer.id } },
  ];
  request.mockResolvedValue({ page: { session: JSON.parse(JSON.stringify(session)), entries: session.history.map((entry, i) => ({ ...entry, index: String(i + 1), deferred: null })), message_order: session.messages.map(m => m.id), checkpoints: [], deferred_messages: [], snapshot_ref: null, cursor: null, revision: 'fixture' } });
  await useApp.getState().open(info.id);
  const first = useApp.getState().sessions[info.id].items;
  expect(first.map((item) => [item.type, item.id])).toEqual([
    ['assistant', old.id], ['user', user.id], ['assistant', answer.id],
  ]);
  useApp.setState({ sessions: {} });
  await useApp.getState().open(info.id);
  expect(useApp.getState().sessions[info.id].items).toEqual(first);
  expect(request).toHaveBeenCalledWith({ type: 'GetSessionPage', session_id: info.id, cursor: null }, { timeoutMs: 30_000 });
});

it('does not pretend to accept a message when no session is selected', async () => {
  await expect(useApp.getState().send('Unsent')).resolves.toBe(false);
  await expect(useApp.getState().sendTextNow('Unsent')).resolves.toBe(false);
  expect(request).not.toHaveBeenCalled();
});

it('keeps the space open when its last session does not load', async () => {
  const { useStartup } = await import('../lib/startup');
  request.mockImplementation(async (c: { type: string }) => {
    if (c.type === 'ListSessions') return { sessions: [info] };
    if (c.type === 'ListSchedules') return { schedules: [] };
    if (c.type === 'ListProviders') return { providers: [] };
    if (c.type === 'GetSessionPage') throw new Error('history_projection_too_large');
    return { type: 'Ok' };
  });
  await useApp.getState().init();
  expect(useApp.getState().activeId).toBe(info.id);
  expect(useApp.getState().historyPaging[info.id].error).toBe(true);
  expect(useStartup.getState().error).toBeNull();
  expect(useStartup.getState().done).toBe(true);
});
