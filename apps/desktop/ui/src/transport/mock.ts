// A stand-in for the core for development and tests. It speaks the real protocol:
// the same commands, answers and events, played with a realistic streaming tempo.
import type { TaskEvidence } from '@protocol/TaskEvidence';
import type { OwnerQuestion } from '@protocol/OwnerQuestion';
import type {
  Command,
  ConnectionState,
  Event,
  LimitSettings,
  LimitWait,
  Message,
  ModelInfo,
  PermissionDecision,
  PermissionRequest,
  PlanItem,
  ProviderInfo,
  ResponseData,
  Schedule,
  SessionInfo,
  SessionState,
  TimedEvent,
  ToolResult,
  Transport,
} from '../protocol/types';
import { expectAnswer, type Answer } from '../protocol/types';
import type { ScopeBreach } from '@protocol/ScopeBreach';
import type { Space } from '@protocol/Space';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import { mockSsh } from './mockSsh';
import type { HookEvent } from '@protocol/HookEvent';
import type { TaskScope } from '@protocol/TaskScope';
import { defaultPrefix } from '../protocol/tools';
import { CopiesMock } from './mockCopies';
import { MergeMock } from './mockMerge';
import { HistoryMock } from './mockHistory';
import type { ToolCallKind } from '@protocol/ToolCallKind';
import type { CompactionSettings } from '@protocol/CompactionSettings';
import type { WebStatus } from '@protocol/WebStatus';
import type { ToolCallModeRule } from '@protocol/ToolCallModeRule';
import type { DelegationSettings } from '@protocol/DelegationSettings';
import type { SandboxSettings } from '@protocol/SandboxSettings';
import { demoSandbox, sandboxView } from './mockSandbox';
import type { ModelCatalog } from '@protocol/ModelCatalog';
import type { AgentInfo } from '@protocol/AgentInfo';
import type { ComputerUseStatus } from '@protocol/ComputerUseStatus';
import type { AgentType } from '@protocol/AgentType';
import type { BrowserStatus } from '@protocol/BrowserStatus';
import type { BrowserSite } from '@protocol/BrowserSite';
import type { McpServer } from '@protocol/McpServer';
import type { Skill } from '@protocol/Skill';
import type { NetworkSettings } from '@protocol/NetworkSettings';
import type { RemoteStatus } from '@protocol/RemoteStatus';
import type { Device } from '@protocol/Device';
import type { GenerationSettings } from '@protocol/GenerationSettings';
import type { AutoSettings } from '@protocol/AutoSettings';
import { MockMemory, MockPrivacy } from './mockPrivacy';
import { ProjectMock } from './mockProject';
import { PullMock } from './mockPull';
import { ATTENTION_REQUESTS, attentionQuestions } from './demoAttention';
import { DEMO_EVIDENCE } from './demoEvidence';
import { QualityMock } from './mockQuality';
import { VaultMock } from './mockVault';
import { HardwareMock, hardwareAsk } from './mockHardware';
import type { WaitCondition } from '@protocol/WaitCondition';
import type { WaitInfo } from '@protocol/WaitInfo';
import { GroupsMock } from './mockGroups';
import { SignInMock } from './signinMock';
import { PROJECT, BROWSER_FRAME, BY_PURPOSE, MCP_PROMPTS, MCP_RESOURCES, MCP_SERVERS, MCP_TOOLS, SKILLS, AGENT_TYPES, APP_INFO, DEVICES, BY_MODEL, byDay, INVENTORY, PRESETS, REGISTRY, SETUP_SCENARIO, AGENTS, BY_ENGINE, DEMO_QUESTIONS, LIMITS, MAIN_SESSION, QUEUE_LANES, HANDOFF_PACKAGE, COMPARE_ANSWERS, compareHistory, limitsPanel, MODELS, MODELS_BY_PROVIDER, PROVIDERS, SCHEDULE_USAGE, USAGE_SUMMARY, buildPrompt, buildSchedules, buildSessions, lastRequest, output, task } from './scenarios';
import type { MessageOrigin } from '@protocol/MessageOrigin';
import type { UsageTotals } from '@protocol/UsageTotals';
import type { ReviewDraft } from '@protocol/ReviewDraft';

const STOP = Symbol('stop');
/** What the demo's summarizer writes. */
const COMPACT_SUMMARY = `The user wants the message queue in the session runner.

- **Done:** \`Queue\` type in \`crates/henia-core/src/queue.rs\`, wired into \`Session::send\`; four unit tests pass.
- **Decided:** messages sent during a step wait for its end; *Send now* cuts the step short.
- **Open:** the UI still shows queued messages as sent. Next: update \`Composer.tsx\` and run the e2e suite.`;

const FRAGMENTS = new Set(['TextDelta', 'ReasoningDelta', 'ToolCallOutput']);

export type Script = (c: Ctx) => Promise<void>;

export interface MockSession {
  info: SessionInfo;
  /** Turns replayed instantly when the session is first opened. */
  history: Script[];
  /** A turn that starts playing live when the session is first opened. */
  live?: Script;
  /** How the agent answers a new user message. */
  reply: (text: string) => Script;
}

/** How long a deleted session can be brought back, as in the core. */
const MOCK_UNDO_MS = 8000;

interface Runtime extends MockSession {
  events: TimedEvent[];
  messages: Message[];
  streaming: Message | null;
  plan: PlanItem[];
  loaded: boolean;
  queue: { queue_id: string; text: string }[];
  ctx: Ctx | null;
  rules: string[];
  /** A queued message the user asked to send now: the running work yields to it. */
  urgent: string | null;
  /** Tokens so far, for the usage events. */
  tokens: { input: number; output: number };
  /** Ends a limit wait at once, set while the turn is paused. */
  wake: (() => void) | null;
}

/** What a subagent does in a scripted turn. */
export interface SubagentPlan {
  name: string;
  model: string;
  engine: string;
  steps: string[];
  /** A command it asks permission for, after its first step. */
  asks?: string;
  summary: string;
}

const sum = (list: UsageTotals[]): UsageTotals =>
  list.reduce(
    (a, b) => ({ requests: a.requests + b.requests, input_tokens: a.input_tokens + b.input_tokens, output_tokens: a.output_tokens + b.output_tokens, reasoning_tokens: a.reasoning_tokens + b.reasoning_tokens, cached_tokens: a.cached_tokens + b.cached_tokens, cost_usd: a.cost_usd + b.cost_usd, unknown_cost_requests: a.unknown_cost_requests + b.unknown_cost_requests, cache_write_tokens: a.cache_write_tokens + b.cache_write_tokens, cache_saved_usd: a.cache_saved_usd + b.cache_saved_usd, routed_saved_usd: a.routed_saved_usd + b.routed_saved_usd }),
    { requests: 0, input_tokens: 0, output_tokens: 0, reasoning_tokens: 0, cached_tokens: 0, cost_usd: 0, unknown_cost_requests: 0, cache_write_tokens: 0, cache_saved_usd: 0, routed_saved_usd: 0 },
  );

/** How an external agent answers in the demo: briefly, or, signed out, with the agent's error. */
function agentReply(agentId: string): MockSession['reply'] {
  return () => async (c) => {
    await c.sleep(900);
    if (SETUP_SCENARIO === 'login' && agentId === 'claude-code') return c.error('Claude Code needs you to sign in (Failed to authenticate: OAuth session expired and could not be refreshed). Sign in by running `claude auth login` in a terminal.');
    await c.say('ready');
    await c.finish();
  };
}

/** An external agent's engine as the core reports it, with the options the agent offers. */
function agentEngine(agentId: string, memory: boolean): SessionInfo['engine'] {
  const agent = AGENTS.find((a) => a.id === agentId);
  return {
    kind: 'agent',
    agent_id: agentId,
    agent_name: agent?.name ?? agentId,
    prompt: 'managed_by_agent',
    agent_picks_model: false,
    memory: memory ? 'tools_only' : null,
    henia_tools: true,
    options: [
      { id: 'model', name: 'Model', description: null, category: 'model', current: 'sonnet', values: [{ value: 'sonnet', name: 'Sonnet', description: 'Fast, for most tasks' }, { value: 'opus', name: 'Opus', description: 'Deeper reasoning, slower' }] },
      { id: 'mode', name: 'Mode', description: null, category: 'mode', current: 'default', values: [{ value: 'default', name: 'Default', description: 'Asks before edits' }, { value: 'plan', name: 'Plan', description: 'Reads and plans, changes nothing' }] },
      { id: 'agent', name: 'Agent', description: null, category: null, current: 'default', values: [{ value: 'default', name: 'Default', description: 'Standard Claude Code agent' }, { value: 'code-reviewer', name: 'code-reviewer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'code-simplifier', name: 'code-simplifier', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'silent-failure-hunter', name: 'silent-failure-hunter', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'type-design-analyzer', name: 'type-design-analyzer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'pr-test-analyzer', name: 'pr-test-analyzer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'comment-analyzer', name: 'comment-analyzer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'architecture-critic', name: 'architecture-critic', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'business-rules-extractor', name: 'business-rules-extractor', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'legacy-analyst', name: 'legacy-analyst', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'scaffolder', name: 'scaffolder', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'security-auditor', name: 'security-auditor', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'test-engineer', name: 'test-engineer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'uplift-migrator', name: 'uplift-migrator', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'version-delta-analyst', name: 'version-delta-analyst', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'conversation-analyzer', name: 'conversation-analyzer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'dependency-reviewer', name: 'dependency-reviewer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'findings-browser', name: 'findings-browser', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'malware-responder', name: 'malware-responder', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'remediation-planning', name: 'remediation-planning', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'troubleshooting', name: 'troubleshooting', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'vulnerability-explainer', name: 'vulnerability-explainer', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }, { value: 'cicd-posture', name: 'cicd-posture', description: 'A plugin agent with its own prompt and tools, for one kind of task.' }] },
    ],
  };
}

const message = (id: string, role: Message['role'], text: string, reasoning = ''): Message => ({
  id, role, text, reasoning, tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false,
});

/** One running turn: emits events with a realistic tempo and can be stopped. */
const sshDemo = mockSsh();

/** One step of an Office connection for the pictures: `?office=sign-in|connect|updating|waiting|failed|ready`. */
const office = () => new URLSearchParams(globalThis.location?.search ?? '').get('office');
const officeSpace = (step: string): Space => ({ ...DEMO_SPACES[0], connected: step !== 'sign-in', runtime_url: step === 'sign-in' || step === 'connect' ? null : 'https://bridge.example.test' });
const officeUpdate = (step: string): SpaceRuntimeUpdate => ({
  epoch: '00000000000000000000000000000000', revision: 1, target_version: '0.1.73', installed_version: step === 'ready' ? '0.1.73' : '0.1.71',
  state: step === 'updating' ? 'checking' : step === 'ready' ? 'current' : 'deferred', ...(step === 'waiting' ? { code: 'busy' as const } : step === 'failed' ? { code: 'cleanup_required' as const } : {}),
});

/** Two Office spaces for the pictures: the page opens with `?spaces`. */
const DEMO_SPACES: Space[] = ['Atlas Office', 'Nord Office'].map((name, i) => ({
  id: `0123456789abcdef0123456789abcde${i}`, name, adapter: 'web_platform', url: `https://office${i}.example.test`, runtime_url: null,
  projects: [{ id: `p${i}`, name, repo: null, path: `/${name}` }], engines: [], connected: true, error: null, policy: {} as Space['policy'],
}));

export class Ctx {
  stopped = false;
  private cancels = new Set<() => void>();
  private open = new Set<string>();
  private pending: { request: PermissionRequest; resolve: (d: PermissionDecision) => void } | null = null;
  /** Simulated clock for instant history, so stored times look like a real session. */
  private clock: number;

  constructor(
    private mock: MockTransport,
    readonly s: Runtime,
    readonly instant: boolean,
  ) {
    this.clock = instant ? s.info.created_at : Date.now();
  }

  now() {
    return this.instant ? this.clock : Date.now();
  }

  emit(event: Event) {
    this.mock.emit(this.s, event, this.now());
  }

  sleep(ms: number): Promise<void> {
    if (this.stopped) return Promise.reject(STOP);
    if (this.instant) {
      this.clock += ms;
      return Promise.resolve();
    }
    return new Promise((resolve, reject) => {
      const cancel = () => {
        clearTimeout(timer);
        reject(STOP);
      };
      const timer = setTimeout(() => {
        this.cancels.delete(cancel);
        resolve();
      }, ms * this.mock.speed);
      this.cancels.add(cancel);
    });
  }

  private state(state: SessionState, last_error: string | null = null) {
    this.s.info = { ...this.s.info, state, last_error, updated_at: this.now() };
    this.emit({ type: 'SessionUpdated', session: this.s.info });
  }

  user(text: string, queue_id: string | null = null, origin?: MessageOrigin) {
    const m = { ...message(this.mock.id('m'), 'user', text), ...(origin && { origin }) };
    this.s.messages.push(m);
    if (this.s.info.title === 'New session') this.s.info = { ...this.s.info, title: text.slice(0, 60) };
    this.emit({ type: 'InputDelivered', queue_id, message: m });
    this.state('running');
  }

  /** Streams an assistant message: optional reasoning first, then the text. */
  async say(text: string, reasoning = '') {
    const m = message(this.mock.id('m'), 'assistant', '', '');
    this.s.streaming = m;
    this.emit({ type: 'MessageStarted', message_id: m.id });
    await this.sleep(350);
    for (const [type, source] of [['ReasoningDelta', reasoning], ['TextDelta', text]] as const) {
      // Roughly 60 to 80 tokens per second, in uneven chunks like a real stream.
      for (const delta of source.match(/\s*\S+(\s+\S+)?(\s+\S+)?/g) ?? []) {
        // A message sent now cuts the answer short; the part already said stays.
        if (this.s.urgent && type === 'TextDelta' && m.text) break;
        if (type === 'TextDelta') m.text += delta;
        else m.reasoning += delta;
        this.emit({ type, message_id: m.id, text: delta });
        await this.sleep(28 + (delta.length % 5) * 9);
      }
    }
    this.s.streaming = null;
    this.s.messages.push(m);
    this.s.info = { ...this.s.info, context_tokens: this.s.info.context_tokens + Math.round((text.length + reasoning.length) / 4) };
    if (this.s.urgent) await this.interject();
  }

  /** Delivers the message the user sent now, right where the work is. */
  private async interject() {
    const queueId = this.s.urgent;
    this.s.urgent = null;
    const item = this.s.queue.find((q) => q.queue_id === queueId);
    if (!item) return;
    this.s.queue = this.s.queue.filter((q) => q !== item);
    this.user(item.text, item.queue_id);
    await this.say('Switching to that now: "' + item.text + '". I will come back to the rest after it.');
  }

  /** A schedule starts the next message. */
  fire(scheduleId: string) {
    this.emit({ type: 'ScheduleFired', schedule_id: scheduleId });
  }

  /**
   * A limit pauses the turn like the core does: until `until`, until the user continues
   * it, or until the turn is stopped. With auto-continue off only the user continues it.
   */
  async pause(kind: LimitWait['kind'], until: number | null, text: string, attempt = 1) {
    const auto = this.s.info.auto_continue ?? this.mock.limitSettings.auto_continue;
    // A lost connection is tried again whatever the limit settings say, as in the core.
    const wait: LimitWait = { kind, engine: `provider:${this.s.info.provider_id}`, until: kind === 'balance' || (!auto && kind !== 'offline') ? null : until, attempt, message: text };
    this.s.info = { ...this.s.info, state: kind === 'balance' ? 'needs_balance' : 'waiting_for_limit', limit_wait: wait, updated_at: this.now() };
    this.emit({ type: 'SessionUpdated', session: this.s.info });
    this.emit({ type: 'TurnPaused', wait });
    let manual = false;
    if (this.instant) {
      this.clock = wait.until ?? this.clock + 60_000;
    } else {
      await new Promise<void>((resolve, reject) => {
        const finish = () => {
          clearTimeout(timer);
          this.cancels.delete(cancel);
          this.s.wake = null;
          resolve();
        };
        const timer = wait.until === null ? undefined : setTimeout(finish, Math.max(0, wait.until - Date.now()) * this.mock.speed);
        const cancel = () => {
          clearTimeout(timer);
          this.s.wake = null;
          reject(STOP);
        };
        this.cancels.add(cancel);
        this.s.wake = () => {
          manual = true;
          finish();
        };
      });
    }
    this.s.info = { ...this.s.info, limit_wait: null };
    this.emit({ type: 'TurnResumed', manual });
    this.state('running');
  }

  /**
   * The delegate tool like the core plays it: one child session per task, run in
   * parallel with their own events, the parent's call ends with their reports.
   */
  async subagents(plans: SubagentPlan[]) {
    const call_id = this.mock.id('c');
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name: 'delegate', arguments: JSON.stringify({ tasks: plans.map((p) => ({ task: p.name, title: p.name })) }), title: null, kind: null });
    const children = plans.map((p) => this.mock.child(this.s, call_id, p));
    await Promise.all(children.map((child, i) => this.mock.playChild(child, plans[i], i)));
    const reports = plans.map((p, i) => `${p.name}: ${children[i].info.state === 'done' ? p.summary : 'stopped'}`).join('\n');
    this.emit({ type: 'ToolCallFinished', call_id, result: { kind: 'text', text: reports }, is_error: false });
  }

/** Children shown as a limit pauses the parent: one waits with it, one runs on another engine. */
  pausedChildren(waits: SubagentPlan, runs: SubagentPlan) {
    const call_id = this.mock.id('c');
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name: 'delegate', arguments: JSON.stringify({ tasks: [{ task: waits.name }, { task: runs.name }] }), title: null, kind: null });
    const waiting = this.mock.child(this.s, call_id, waits, 'waiting_for_limit');
    const elsewhere = this.mock.child(this.s, call_id, runs);
    void this.mock.playChild(elsewhere, runs, 1);
    return { waiting, elsewhere, call_id };
  }

  /** The waiting child goes on once the limit is over; the parent's call ends with both reports. */
  finishChildren(waiting: Runtime, elsewhere: Runtime) {
    const now = this.now();
    waiting.info = { ...waiting.info, state: 'done', updated_at: now };
    this.mock.emit(waiting, { type: 'SessionUpdated', session: waiting.info }, now);
    const call = this.s.events.find((e) => e.event.type === 'ToolCallStarted' && e.event.name === 'delegate');
    if (call?.event.type === 'ToolCallStarted') this.emit({ type: 'ToolCallFinished', call_id: call.event.call_id, result: { kind: 'text', text: `${waiting.info.title}: done\n${elsewhere.info.title}: ${elsewhere.info.state}` }, is_error: false });
  }

  /** One step of a child: a titled call as an external agent reports it. */
  async agentStep(title: string, kind: ToolCallKind, ms: number) {
    const call_id = this.mock.id('c');
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name: kind, arguments: '{}', title, kind });
    await this.sleep(ms);
    this.emit({ type: 'ToolCallFinished', call_id, result: { kind: 'text', text: 'ok' }, is_error: false });
  }

  /** Counts tokens of a request the way the core reports them. */
  usage(input: number, output: number) {
    const s = this.s;
    s.tokens = { input: s.tokens.input + input, output: s.tokens.output + output };
    const totals = (i: number, o: number): UsageTotals => ({ requests: 1, input_tokens: i, output_tokens: o, reasoning_tokens: 0, cached_tokens: 0, cost_usd: 0, unknown_cost_requests: 0, cache_write_tokens: 0, cache_saved_usd: 0, routed_saved_usd: 0 });
    this.emit({
      type: 'UsageRecorded',
      record: { at: this.now(), session_id: s.info.id, engine: `provider:${s.info.provider_id}`, model: s.info.model, input_tokens: input, output_tokens: output, reasoning_tokens: 0, cached_tokens: 0, cost_usd: null, cost_source: 'unknown', schedule_id: null, cache_write_tokens: 0 },
      session_total: totals(s.tokens.input, s.tokens.output),
      root_session_id: s.info.parent_id ?? s.info.id,
      root_total: totals(s.tokens.input, s.tokens.output),
    });
  }

  /** Runs a tool call. Command output is streamed line by line over `ms`. */
  async tool(name: string, args: Record<string, unknown>, result: ToolResult, ms = 600, is_error = false) {
    const call_id = this.mock.id('c');
    this.open.add(call_id);
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name, arguments: JSON.stringify(args), title: null, kind: null });
    const hardware = hardwareAsk(name, args);
    if (hardware) {
      const answer = await this.hardwareAsk(call_id, name, hardware);
      if (answer.type === 'Deny') {
        result = { kind: 'text', text: 'The user did not allow it.' };
        is_error = true;
        ms = 50;
      }
    }
    if (name === 'shell' || name === 'edit_file' || name === 'write_file' || name.startsWith('web_')) {
      const answer = await this.permission(call_id, name, args);
      if (answer.type === 'Deny') {
        result = { kind: 'text', text: 'The user did not allow this action.' };
        is_error = true;
        ms = 50;
      } else if (answer.type === 'Modify' && result.kind === 'command') {
        result = { ...result, output: `[The user changed the command to: ${answer.command}]\n${result.output}` };
      }
    }
    if (result.kind === 'command' && !is_error && !this.instant) {
      const lines = result.output.split('\n');
      for (let i = 0; i < lines.length; i++) {
        await this.sleep(ms / lines.length);
        this.emit({ type: 'ToolCallOutput', call_id, stream: 'stdout', chunk: lines[i] + (i < lines.length - 1 ? '\n' : '') });
      }
    } else {
      await this.sleep(ms);
    }
    this.open.delete(call_id);
    this.emit({ type: 'ToolCallFinished', call_id, result, is_error });
    if (name === 'update_plan') this.plan((args.items as PlanItem[]) ?? []);
    if (this.s.urgent) await this.interject();
  }

  /** A command that uses secrets: asked once per session like the core, the values hidden. */
  async secretTool(names: string[], command: string, result: ToolResult, ms = 900) {
    const call_id = this.mock.id('c');
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name: 'shell', arguments: JSON.stringify({ command }), title: null, kind: 'execute' });
    if (names.some((n) => !this.mock.secretsOf(this.s.info.id).has(n))) {
      const answer = await this.ask({ request_id: this.mock.id('p'), call_id, tool: 'shell', kind: 'secret', command, path: null, can_always: true, title: null, secret: { names, outside_scope: false } });
      if (answer.type === 'Deny') {
        this.emit({ type: 'ToolCallFinished', call_id, result: { kind: 'text', text: `The user did not allow ${names.join(', ')} in this call.` }, is_error: true });
        return;
      }
      if (answer.type === 'AllowAlways') names.forEach((n) => this.mock.secretsOf(this.s.info.id).add(n));
    }
    await this.sleep(ms);
    this.emit({ type: 'ToolCallFinished', call_id, result, is_error: false });
  }

  /** `wait_for`: one live line, met after `ms` unless the user cancels it first. */
  async waitFor(conditions: WaitCondition[], ms: number, outcome: string, all = false) {
    const call_id = this.mock.id('c');
    this.emit({ type: 'ToolCallStarted', message_id: this.mock.id('m'), call_id, name: 'wait_for', arguments: JSON.stringify({ conditions, all }), title: null, kind: null });
    const wait: WaitInfo = { id: this.mock.id('w'), call_id, conditions, all, background: false, state: 'waiting', started_at: this.now(), timeout_ms: 600_000, ended_at: null, outcome: null };
    this.emit({ type: 'WaitUpdated', wait });
    let cancelled = false;
    if (this.instant) await this.sleep(ms);
    else {
      await Promise.race([
        this.sleep(ms),
        new Promise<void>((resolve) =>
          this.mock.waits.set(wait.id, () => {
            cancelled = true;
            resolve();
          }),
        ),
      ]);
      this.mock.waits.delete(wait.id);
    }
    const state: WaitInfo['state'] = cancelled ? 'cancelled' : 'met';
    this.emit({ type: 'WaitUpdated', wait: { ...wait, state, ended_at: this.now(), outcome: cancelled ? 'cancelled by the user' : outcome } });
    this.emit({ type: 'ToolCallFinished', call_id, result: { kind: 'text', text: cancelled ? 'Stopped: cancelled by the user.' : `Done: ${outcome}.` }, is_error: false });
  }

  /** A hook of the project ran, as the core reports it. */
  hook(event: HookEvent, command: string, exit_code: number, output: string, blocked = false) {
    this.emit({ type: 'HookRan', id: this.mock.id('h'), event, command, blocked, output, exit_code, timed_out: false });
  }

  /** The core summarized the older history going to the model. */
  compacted(count: number, summary: string, auto = true, before = 0, after = 0) {
    this.emit({
      type: 'HistoryCompacted',
      compaction: { id: this.mock.id('k'), summary, upto_message_id: '', compacted_messages: count, auto, model: this.s.info.model, tokens_before: before, tokens_after: after },
    });
  }

  plan(plan: PlanItem[]) {
    this.s.plan = plan;
    this.emit({ type: 'PlanUpdated', plan });
  }

  /** Asks the user like the core does: not in full access mode or after "always allow". */
  private async permission(call_id: string, tool: string, args: Record<string, unknown>): Promise<PermissionDecision> {
    const web = tool.startsWith('web_');
    const target = typeof args.url === 'string' ? args.url : typeof args.query === 'string' ? args.query : null;
    const command = web ? target : typeof args.command === 'string' ? args.command : null;
    const mode = this.s.info.permission_mode;
    // `?ask=budget` or `?ask=merge`: the pending question is the budget's or the merge queue's.
    const askAs = new URLSearchParams(globalThis.location?.search ?? '').get('ask');
    if (askAs === 'budget' && tool === 'shell') return this.ask({ request_id: this.mock.id('p'), call_id: '', tool: 'my_budget', kind: 'budget', command: '10.00 USD', path: null, can_always: false, title: null });
    if (askAs === 'merge' && tool === 'shell') return this.ask({ request_id: this.mock.id('p'), call_id, tool: 'merge_queue', kind: 'command', command: 'merge queue: merge "Queue limits" into main, run the project’s verify command and commit', path: null, can_always: false, title: null });
    // `?ask=delete`: the pending question is a deletion, with what it would take.
    if (askAs === 'delete' && tool === 'shell') return this.ask({ request_id: this.mock.id('p'), call_id, tool, kind: 'command', command: 'Remove-Item -Recurse -Force ..\\worktree\\release', path: null, can_always: true, title: null, removal: { targets: ['C:\\work\\worktree\\release'], files: 18240, bytes: 642_000_000, unrecoverable: 17102, links: [{ path: 'C:\\work\\worktree\\release\\node_modules', target: 'C:\\work\\app\\node_modules', followed: true }], history: false, unknown: false, truncated: false } });
    const breach = scopeBreach(this.s.info.scope ?? null, tool, args);
    if (breach) return this.ask({ request_id: this.mock.id('p'), call_id, tool, kind: 'scope', command: null, path: String(args.path ?? ''), can_always: true, title: null, scope: breach });
    if (web && (mode === 'full_access' || this.s.rules.includes(`tool:${tool}`))) return { type: 'AllowOnce' };
    if (!web && (mode === 'full_access' || (mode === 'accept_edits' && !command))) return { type: 'AllowOnce' };
    if (command && this.s.rules.some((r) => command === r || command.startsWith(r + ' '))) return { type: 'AllowOnce' };
    const request: PermissionRequest = {
      request_id: this.mock.id('p'),
      call_id,
      tool,
      kind: web ? 'internet' : command ? 'command' : 'edit',
      command,
      path: typeof args.path === 'string' ? args.path : null,
      can_always: true,
      title: web ? (tool === 'web_search' ? 'Search the web' : 'Fetch a web page') : null,
    };
    const decision = await this.ask(request);
    if (decision.type === 'AllowAlways' && web) this.s.rules.push(`tool:${tool}`);
    else if (decision.type === 'AllowAlways') {
      if (command) this.s.rules.push(decision.prefix ?? defaultPrefix(command));
      else this.s.info = { ...this.s.info, permission_mode: 'accept_edits' };
    }
    return decision;
  }

  /** Shows the request and waits for the answer. "Always" on a scope request widens it. */
  /** Hardware asks the first time in the session; "allow for this session" is kept until it ends. */
  private async hardwareAsk(call_id: string, tool: string, what: string): Promise<PermissionDecision> {
    if (this.s.rules.includes(`hardware:${tool}`)) return { type: 'AllowOnce' };
    const decision = await this.ask({ request_id: this.mock.id('p'), call_id, tool, kind: 'hardware', command: what, path: null, can_always: true, title: null });
    if (decision.type === 'AllowAlways') this.s.rules.push(`hardware:${tool}`);
    return decision;
  }

  private async ask(request: PermissionRequest): Promise<PermissionDecision> {
    this.state('waiting_for_user');
    this.emit({ type: 'PermissionRequested', request });
    if (this.instant) {
      this.state('running');
      return { type: 'AllowOnce' };
    }
    const decision = await new Promise<PermissionDecision>((resolve, reject) => {
      const cancel = () => reject(STOP);
      this.cancels.add(cancel);
      this.pending = {
        request,
        resolve: (d) => {
          this.cancels.delete(cancel);
          resolve(d);
        },
      };
    });
    this.pending = null;
    const scope = this.s.info.scope;
    if (request.kind === 'scope' && decision.type === 'AllowAlways' && scope && request.path) {
      const dir = request.path.includes('/') ? `${request.path.slice(0, request.path.lastIndexOf('/'))}/**` : request.path;
      this.s.info = { ...this.s.info, scope: { ...scope, globs: [...scope.globs, dir] } };
    }
    this.state('running');
    return decision;
  }

  resolve(request_id: string, decision: PermissionDecision) {
    if (this.pending?.request.request_id !== request_id) throw new Error('This permission request is no longer waiting for an answer.');
    this.pending.resolve(decision);
  }

  error(text: string) {
    this.emit({ type: 'Error', message: text });
    this.end('error', text);
  }

  /** A step boundary: input queued while the step ran is delivered here. */
  async step() {
    while (this.s.queue.length) {
      const { queue_id, text } = this.s.queue.shift()!;
      this.user(text, queue_id);
      await this.say(`Noted: "${text}". I will take this into account in the remaining steps.`);
    }
  }

  async finish(evidence?: TaskEvidence) {
    await this.step();
    this.end('finished', null, evidence);
  }

  private end(reason: 'finished' | 'stopped' | 'error', error: string | null = null, evidence?: TaskEvidence) {
    const model = MODELS.find((m) => m.id === this.s.info.model);
    const prompt_tokens = this.s.info.context_tokens + 4200;
    const completion_tokens = Math.round(prompt_tokens * 0.06);
    const cost = model?.input_usd != null && model.output_usd != null ? (prompt_tokens * model.input_usd + completion_tokens * model.output_usd) / 1e6 : null;
    this.emit({ type: 'TurnFinished', reason, usage: { prompt_tokens, completion_tokens, reasoning_tokens: 0 }, cost, usage_known: !(this.s.info.engine.kind === 'agent' && this.s.info.engine.agent_id === 'codex'), ...(evidence && { evidence: { ...evidence, at: this.now() } }) });
    if (!this.instant && reason !== 'stopped' && this.s.info.kind !== 'subagent') this.s.info = { ...this.s.info, unseen: { at: Date.now(), ...(evidence && { outcome: evidence.outcome }) } };
    this.state(reason === 'finished' ? 'done' : reason === 'stopped' ? 'idle' : 'error', error);
  }

  stop() {
    this.stopped = true;
    for (const cancel of [...this.cancels]) cancel();
    this.cancels.clear();
  }

  /** Called once the script unwinds after stop(): closes what was left open. */
  settleStopped() {
    this.s.info = { ...this.s.info, limit_wait: null };
    if (this.s.streaming) {
      if (this.s.streaming.text) this.s.messages.push(this.s.streaming);
      this.s.streaming = null;
    }
    for (const call_id of this.open) this.emit({ type: 'ToolCallFinished', call_id, result: { kind: 'text', text: 'Stopped by the user.' }, is_error: true });
    this.end('stopped');
    for (const q of this.s.queue.splice(0)) this.emit({ type: 'InputCancelled', queue_id: q.queue_id });
  }
}

export class MockTransport implements Transport {
  private attachedImages = new Map<string, string>();
  limitSettings: LimitSettings = { auto_continue: true, max_wait_minutes: 360, max_attempts: 6 };
  private armed = false;
  private schedules = new Map<string, { s: Schedule; timer: ReturnType<typeof setTimeout> | undefined }>();
  private listeners = new Set<(sessionId: string, e: Event) => void>();
  private project = new ProjectMock(new URLSearchParams(globalThis.location?.search ?? ''));
  private hardware = new HardwareMock((e) => this.listeners.forEach((l) => l('', e)));
  private vault = new VaultMock(new URLSearchParams(globalThis.location?.search ?? '').has('nosecrets'));
  /** Running `wait_for` calls, ended early by CancelToolWait. */
  readonly waits = new Map<string, () => void>();
  private allowed = new Map<string, Set<string>>();
  /** Secrets allowed for the rest of a session. */
  secretsOf(id: string): Set<string> {
    let set = this.allowed.get(id);
    if (!set) this.allowed.set(id, (set = new Set()));
    return set;
  }
  private merge = new MergeMock((sid, e) => this.listeners.forEach((l) => l(sid, e)));
  private pulls = new PullMock();
  private quality = new QualityMock((sid, e) => this.listeners.forEach((l) => l(sid, e)));
  private copies = new CopiesMock((sid, e) => this.listeners.forEach((l) => l(sid, e)), new URLSearchParams(globalThis.location?.search ?? '').has('orphans'), new URLSearchParams(globalThis.location?.search ?? '').has('copybusy'));
  private sessions = new Map<string, Runtime>();
  private reviewDrafts = new Map<string, ReviewDraft>();
  private history = new HistoryMock((sid, e) => this.listeners.forEach((l) => l(sid, e)), new URLSearchParams(globalThis.location?.search ?? ''));
  private signIns = new SignInMock(
    (sid, e) => this.listeners.forEach((l) => l(sid, e)),
    (id) => this.agents.find((a) => a.id === id && a.can_sign_in)?.name ?? null,
    (id) => (this.agents = this.agents.map((a) => (a.id === id ? { ...a, signed_in: true } : a))),
    () => this.speed,
  );
  private providers: ProviderInfo[] = PROVIDERS.map((p) => ({ ...p }));
  private basePrompt: string | null = null;
  /** Usage data and long-term memory, as the core keeps them. */
  readonly privacy = new MockPrivacy();
  readonly memory: MockMemory;
  private seq = 0;
  /** Silences broadcasting while history is replayed. */
  private quiet = false;
  private groups: GroupsMock;
  /** `?question`: the first session has open questions of the agent. */
  private questions = new Map<string, OwnerQuestion[]>();

  /** `speed` scales every delay: 1 is realistic. `perf` adds a long transcript. */
  constructor(
    readonly speed = 1,
    perf = 0,
  ) {
    this.memory = new MockMemory(speed);
    for (const s of buildSessions(perf)) this.add(s);
    if (new URLSearchParams(globalThis.location?.search ?? '').has('question')) {
      const first = [...this.sessions.values()][0];
      this.questions.set(first.info.id, DEMO_QUESTIONS);
      first.info = { ...first.info, open_questions: DEMO_QUESTIONS.length };
    }
    if (this.sessions.has('demo-42')) for (const [id, open] of Object.entries(attentionQuestions())) this.questions.set(id, open);
    this.groups = new GroupsMock(new URLSearchParams(globalThis.location?.search ?? ''), {
      sessions: () => [...this.sessions.values()].map((x) => x.info),
      update: (info, quiet) => {
        const s = this.sessions.get(info.id)!;
        s.info = info;
        if (!quiet) this.emit(s, { type: 'SessionUpdated', session: info }, Date.now());
      },
    });
    // The demo schedules start ticking once the UI lists them, so tests without them stay quiet.
    // `?notasks` shows the task list empty.
    if (!new URLSearchParams(globalThis.location?.search ?? '').has('notasks')) for (const s of buildSchedules(Date.now())) this.schedules.set(s.id, { s, timer: undefined });
  }

  /** Keeps a schedule and starts its timer. Timers past a day are not armed in the demo. */
  private arm(s: Schedule) {
    const prev = this.schedules.get(s.id);
    clearTimeout(prev?.timer);
    const wait = s.next_run - Date.now();
    const timer = wait < 86_400_000 && !s.paused && !s.done && s.kind.type !== 'event' ? setTimeout(() => this.fireSchedule(s.id), Math.max(0, wait) * this.speed) : undefined;
    this.schedules.set(s.id, { s, timer });
  }

  private fireSchedule(id: string, manual = false) {
    const entry = this.schedules.get(id);
    const session = entry && this.sessions.get(entry.s.session_id);
    if (!entry || !session) return;
    const now = Date.now();
    this.emit(session, { type: 'ScheduleFired', schedule_id: id }, now);
    void this.handle({ type: 'SendMessage', session_id: session.info.id, text: entry.s.prompt });
    const run = { started_at: now, finished_at: now, session_id: session.info.id, engine_label: session.info.model ?? session.info.engine.agent_name ?? '', outcome: 'finished' as const, switches: [], summary: '', events: [] };
    const s: Schedule = { ...entry.s, runs: entry.s.runs + 1, last_run: now, history: [...entry.s.history, run].slice(-20) };
    if (!manual) {
      if (s.kind.type === 'once') s.done = true;
      else s.next_run = now + (s.kind.type === 'every' ? s.kind.minutes : s.kind.type === 'self_paced' ? s.kind.max_minutes : 24 * 60) * 60_000;
    }
    this.arm(s);
    this.emit(session, { type: 'ScheduleUpdated', schedule: s }, now);
  }

  id(prefix: string) {
    return `${prefix}${++this.seq}`;
  }

  private add(s: MockSession) {
    this.sessions.set(s.info.id, { ...s, events: [], messages: [], streaming: null, plan: [], loaded: false, queue: [], ctx: null, rules: ['cargo test'], urgent: null, tokens: { input: 0, output: 0 }, wake: null });
  }

  /** A child session of a delegate call: a subagent until it is turned into a subsession. */
  child(parent: Runtime, callId: string, p: SubagentPlan, state: SessionState = 'running'): Runtime {
    const now = Date.now();
    const engine: SessionInfo['engine'] = p.engine === 'Henia agent' ? MAIN_SESSION.engine : { kind: 'agent', agent_id: p.engine.toLowerCase().replace(/\s+/g, '-'), agent_name: p.engine, prompt: 'managed_by_agent', options: [], agent_picks_model: false };
    const info: SessionInfo = {
      ...parent.info, id: this.id('s'), title: p.name, state, model: p.model, model_info: null, context_tokens: 0, last_error: null, created_at: now, updated_at: now,
      engine, parent_id: parent.info.id, parent_call_id: callId, kind: 'subagent', depth: parent.info.depth + 1, agent_type: 'general', limit_wait: null,
    };
    this.add({ info, history: [], reply: parent.reply });
    const child = this.sessions.get(info.id)!;
    child.loaded = true;
    this.emit(child, { type: 'SessionUpdated', session: info }, now);
    return child;
  }

  /** Plays a child's task: steps, a permission request if it asks, its report. */
  playChild(child: Runtime, p: SubagentPlan, i: number): Promise<void> {
    return new Promise((done) => {
      this.run(child, async (c) => {
        c.user(p.name);
        for (const [n, step] of p.steps.entries()) {
          await c.sleep(1600 + i * 500);
          c.usage(2400 + i * 300, 180 + i * 40);
          await c.agentStep(step, n === 0 ? 'read' : 'search', 400);
          if (n === 0 && p.asks) await c.tool('shell', { command: p.asks }, output('test result: ok. 12 passed; 0 failed'), 700);
          await c.step();
        }
        await c.sleep(1200);
        await c.say(p.summary);
        await c.finish();
      }, done);
    });
  }

  /** Chosen models and the time of the last load, by provider. */
  private catalogs = new Map<string, { enabled: Set<string>; fetched_at: number | null }>();

  private catalog(providerId: string): ModelCatalog {
    const models = this.modelsOf(providerId);
    let c = this.catalogs.get(providerId);
    if (!c) {
      c = { enabled: new Set(models.filter((m) => m.supports_tools !== false).map((m) => m.id)), fetched_at: null };
      this.catalogs.set(providerId, c);
    }
    return { provider_id: providerId, fetched_at: c.fetched_at, models: models.map((info) => ({ info, enabled: c.enabled.has(info.id), is_new: false, removed: false })) };
  }

  private agentTypes: AgentType[] = AGENT_TYPES;
  private rules = [{ project_path: PROJECT, rule: 'cargo test' }, { project_path: PROJECT, rule: 'git status' }, { project_path: 'C:\\dev\\henia-site', rule: 'npm run build' }];
  private browser: BrowserStatus = { running: false, executable: 'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe', url: null, control: 'agent' };
  private sites: BrowserSite[] = [{ origin: 'https://github.com', allowed: true }, { origin: 'https://docs.rs', allowed: true }, { origin: 'https://ads.example.com', allowed: false }];

  /** Events that belong to no session, like the browser's. */
  private global(event: Event) {
    if (this.quiet) return;
    for (const l of this.listeners) l('', event);
  }

  private browserChanged(change: Partial<BrowserStatus>): ResponseData {
    this.browser = { ...this.browser, ...change };
    this.global({ type: 'BrowserUpdated', browser: this.browser });
    return { type: 'Browser', browser: this.browser };
  }
  private mcp: McpServer[] = SETUP_SCENARIO === 'none' ? [] : MCP_SERVERS;
  private skills: Skill[] = SETUP_SCENARIO === 'none' ? [] : SKILLS;

  private mcpOf(id: string): McpServer {
    const m = this.mcp.find((x) => x.id === id);
    if (!m) throw new Error('This connector does not exist any more.');
    return m;
  }
  private network: NetworkSettings = { enabled: true, port: 4747 };
  private remote: RemoteStatus = {
    settings: { enabled: true, relay_url: 'https://app.henia.site', notify_connect: true },
    online: true,
    error: null,
    devices: [
      { id: 'phone-1', name: 'iPhone', paired_at: Date.now() - 6 * 86_400_000, last_seen: Date.now() - 60_000, online: true },
      { id: 'phone-2', name: 'Pixel 8', paired_at: Date.now() - 20 * 86_400_000, last_seen: Date.now() - 3 * 3_600_000, online: false },
    ],
  };
  private devices: Device[] = DEVICES;
  private generation: GenerationSettings = { provider_id: 'venice', model: 'flux-dev' };
  private auto: AutoSettings = { judge_provider_id: null, judge_model: null };
  private compaction: CompactionSettings = { enabled: true, threshold_percent: 80, default_window: 128_000, provider_id: null, model: null };
  private web: WebStatus = { settings: { search_provider: 'venice', venice_provider_id: null, allow_local: false }, has_brave_key: false, has_tavily_key: true, venice_provider_id: 'venice' };
  private toolModes: ToolCallModeRule[] = [{ provider_id: 'ollama', model: null, mode: 'text' }];
  private computerUse: ComputerUseStatus = { supported: true, enabled: false, reason: null };

  /** API keys as saved, so a wrong one can be refused. */
  private keys = new Map<string, string>();
  private engineSettings: import('@protocol/EngineSettings').EngineSettings = { relay_auto: false, relay_order: [{ kind: 'agent', agent_id: 'codex', model: null }, { kind: 'henia', provider_id: 'venice', model: 'qwen3-coder' }], show_estimate: false, auto_review: true, cheap_model: null };
  private roles: import('@protocol/Roles').Roles = { plan: { kind: 'agent', agent_id: 'claude-code', model: null }, code: null, review: { kind: 'agent', agent_id: 'codex', model: null } };
  private compares = new Map<string, import('@protocol/CompareGroup').CompareGroup>(compareHistory().map((g) => [g.id, g]));
  private agents: AgentInfo[] =
    SETUP_SCENARIO === 'none' ? [] : SETUP_SCENARIO === 'login' ? AGENTS.map((a) => (a.status === 'ready' ? { ...a, signed_in: false } : a)) : SETUP_SCENARIO === 'adapter' ? AGENTS.map((a) => (a.id === 'codex' ? { ...a, status: 'needs_adapter' as const, install_command: 'npm install -g @zed-industries/codex-acp' } : a)) : AGENTS;

  /** The models of a provider: by its id, else by what its address points at. */
  private modelsOf(providerId: string): ModelInfo[] {
    if (MODELS_BY_PROVIDER[providerId]) return MODELS_BY_PROVIDER[providerId];
    const url = this.providers.find((p) => p.id === providerId)?.base_url ?? '';
    if (url.includes('venice')) return MODELS_BY_PROVIDER.venice;
    if (url.includes('openrouter') || url.includes('aggregator')) return MODELS_BY_PROVIDER.aggregator;
    if (url.includes('localhost') || url.includes('127.0.0.1')) return MODELS_BY_PROVIDER.ollama;
    return MODELS_BY_PROVIDER.venice.slice(0, 3);
  }

  private sandbox = new Map<string | null, SandboxSettings>([[null, demoSandbox()]]);
  private delegation: DelegationSettings = { mode: 'subsession', subsession_target: { kind: 'inherit' }, subagent_target: { kind: 'inherit' }, max_concurrent: 4, max_depth: 1, isolation: 'shared', copy_skips: ['node_modules', 'target', '.venv', 'dist'] };

  /** Tokens and cost of a session's finished turns and of its child's requests. */
  private totals(x: Runtime): UsageTotals {
    let u = { requests: x.tokens.input ? 1 : 0, input_tokens: x.tokens.input, output_tokens: x.tokens.output, cost_usd: 0, unknown: x.tokens.input ? 1 : 0 };
    for (const { event } of x.events) {
      if (event.type !== 'TurnFinished') continue;
      u = { requests: u.requests + 1, input_tokens: u.input_tokens + event.usage.prompt_tokens, output_tokens: u.output_tokens + event.usage.completion_tokens, cost_usd: u.cost_usd + (event.cost ?? 0), unknown: u.unknown + (event.cost === null ? 1 : 0) };
    }
    return { requests: u.requests, input_tokens: u.input_tokens, output_tokens: u.output_tokens, reasoning_tokens: 0, cached_tokens: Math.floor(u.input_tokens * 0.8), cost_usd: u.cost_usd, unknown_cost_requests: u.unknown, cache_write_tokens: 0, cache_saved_usd: 0, routed_saved_usd: 0 };
  }

  /** The running work yields to this queued message at the next point it can. */
  private sendNow(s: Runtime, queueId: string) {
    s.urgent = queueId;
    this.emit(s, { type: 'InputSentNow', queue_id: queueId }, Date.now());
  }

  emit(s: Runtime, event: Event, at: number) {
    if (!FRAGMENTS.has(event.type)) s.events.push({ at, event });
    if (this.quiet) return;
    for (const l of this.listeners) l(s.info.id, event);
  }

  subscribe(listener: (sessionId: string, e: Event) => void) {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  onState(listener: (state: ConnectionState) => void) {
    listener('open');
    return () => {};
  }

  /** Plays a turn live. Stop unwinds the script through the STOP rejection. */
  private run(s: Runtime, script: Script, done?: () => void) {
    const ctx = new Ctx(this, s, false);
    s.ctx = ctx;
    script(ctx)
      .catch((e) => {
        if (e !== STOP) throw e;
        ctx.settleStopped();
      })
      .finally(() => {
        s.ctx = null;
        done?.();
      });
  }

  private async load(s: Runtime) {
    if (s.loaded) return;
    s.loaded = true;
    this.quiet = true;
    const { updated_at, state } = s.info;
    for (const turn of s.history) await turn(new Ctx(this, s, true));
    // As in the core, the time of the last change never goes back.
    s.info = { ...s.info, updated_at: Math.max(updated_at, s.info.updated_at), ...(state === 'waiting_for_user' && { state }) };
    this.quiet = false;
    // The PTY fix was asked for twice: the switcher shows the earlier answer.
    if (s.info.id === 'demo-4') this.history.seed(s, 'The test fails because the resize event can arrive late. I added a 200 ms sleep before the assertion.');
    if (s.live) this.run(s, s.live);
  }

  async request<C extends Command>(command: C): Promise<Answer<C>> {
    return expectAnswer(command, await this.handle(command));
  }

  /** The session and every session started from it, the session first. */
  private familyOf(id: string): Runtime[] {
    const out = [this.sessions.get(id)!];
    for (let i = 0; i < out.length; i++) for (const x of this.sessions.values()) if (x.info.parent_id === out[i].info.id && !out.includes(x)) out.push(x);
    return out;
  }

  private snapshot(s: Runtime) {
    return {
      info: s.info,
      messages: s.messages.slice(),
      streaming: s.streaming ? { ...s.streaming } : null,
      plan: s.plan,
      queued: s.queue.slice(),
      pending_permission: null,
      questions: this.questions.get(s.info.id) ?? [],
      history: s.events.slice(),
      forks: this.history.forksOf(s),
    };
  }

  private async handle(cmd: Command): Promise<ResponseData> {
    const sid = 'session_id' in cmd ? cmd.session_id : null;
    const s = sid ? this.sessions.get(sid) : undefined;
    if (sid && !s) throw new Error('This session does not exist.');
    if (cmd.type === 'GetQuality' && cmd.seen !== undefined && s) {
      s.info = { ...s.info, unseen: undefined };
      this.emit(s, { type: 'SessionUpdated', session: s.info }, Date.now());
    }
    const copies = this.copies.handle(cmd) ?? this.merge.handle(cmd) ?? this.project.handle(cmd) ?? this.vault.handle(cmd) ?? this.hardware.handle(cmd) ?? this.quality.handle(cmd) ?? this.pulls.handle(cmd);
    if (copies) return copies;
    switch (cmd.type) {
      case 'OpenExternalSession':
        throw new Error('External conversation import requires a CLI runtime.');
      case 'GetLook':
        return { type: 'Look', look: null };
      case 'SetLook':
        return { type: 'Ok' };
      case 'ListSpaces':
        if (office()) return { type: 'Spaces', spaces: [officeSpace(office()!)] };
        return { type: 'Spaces', spaces: new URLSearchParams(globalThis.location?.search ?? '').has('spaces') ? DEMO_SPACES : new URLSearchParams(globalThis.location?.search ?? '').has('ssh') ? [sshDemo.space] : [] };
      case 'ListSshHosts':
      case 'CheckSshHost':
      case 'SshServer':
        return sshDemo.handle(cmd);
      case 'ConnectSpaceRuntime':
      case 'SpaceFiles':
      case 'SpaceEdit':
      case 'OpenSpaceRuntime':
      case 'CloseSpaceRuntime':
      case 'SpaceCoreSend':
      case 'SaveSpace':
      case 'DeleteSpace':
      case 'OpenSpace':
      case 'CloseSpace':
      case 'RefreshSpace':
      case 'RefreshSpaceProjects':
      case 'SpaceInput':
      case 'SetSpaceViewport':
      case 'ListSpaceSessions':
      case 'OpenSpaceTerminal':
      case 'WriteSpaceTerminal':
      case 'ResizeSpaceTerminal':
      case 'GetSpaceSessionEvents':
        throw new Error('Workspace connections require the running Henia core. They are not available in the demo.');
      case 'ListSessions':
        return { type: 'Sessions', sessions: [...this.sessions.values()].map((x) => x.info).filter((x) => !x.deleted_at) };

      case 'ListProjectGroups':
      case 'CreateProjectGroup':
      case 'RenameProjectGroup':
      case 'ReorderProjectGroups':
      case 'SetProjectGroupCollapsed':
      case 'DeleteProjectGroup':
      case 'MoveSessionToGroup':
        return this.groups.handle(cmd)!;

      case 'SetSessionRoots': {
        const info = { ...s!.info, extra_roots: cmd.roots.filter((r, i, all) => r.trim() && all.indexOf(r) === i) };
        s!.info = info;
        this.emit(s!, { type: 'SessionUpdated', session: info }, Date.now());
        return { type: 'Ok' };
      }

      case 'ListMergeQueue':
      case 'QueueMerge':
      case 'RetryMerge':
      case 'RemoveMerge':
      case 'ResolveMerge':
      case 'SetAutoMerge':
      case 'GetBudget':
      case 'GetBudgetPolicy':
      case 'SetBudgetPolicy':
        return this.merge.handle(cmd)!;

      case 'ReadImage':
        if (this.attachedImages.has(`${cmd.session_id}:${cmd.path}`)) return { type: 'ImageData', data_url: this.attachedImages.get(`${cmd.session_id}:${cmd.path}`)! };
        throw new Error('This picture is not available in the demo.');
      case 'ReadMedia':
        throw new Error('Media files require a connected core.');
      case 'SaveAttachment': {
        const path = `C:/Users/you/AppData/Roaming/Henia/attachments/${s!.info.id}/${cmd.name.replace(/[\\/:*?"<>|]/g, '_') || 'attachment'}`;
        const extension = cmd.name.split('.').pop()?.toLowerCase() ?? '';
        const mime = ({ png: 'image/png', jpg: 'image/jpeg', jpeg: 'image/jpeg', gif: 'image/gif', webp: 'image/webp', svg: 'image/svg+xml' } as Record<string, string>)[extension];
        if (mime) this.attachedImages.set(`${s!.info.id}:${path}`, `data:${mime};base64,${cmd.data}`);
        return { type: 'Attachment', path };
      }

      case 'CreateSession': {
        const template = [...this.sessions.values()][0];
        const now = Date.now();
        const info: SessionInfo = {
          ...template.info,
          id: this.id('s'),
          title: 'New session',
          project_path: cmd.project_path,
          state: 'idle',
          permission_mode: 'ask',
          context_tokens: 0,
          last_error: null,
          created_at: now,
          updated_at: now,
          group_id: this.groups.groupFor(cmd.parent_id, cmd.group_id),
          extra_roots: [],
          ...(cmd.agent_id ? { engine: agentEngine(cmd.agent_id, this.memory.state === 'connected'), provider_id: null, model: null, model_info: null, context_limit: null } : {}),
        };
        this.add({ info, history: [], reply: cmd.agent_id ? agentReply(cmd.agent_id) : template.reply });
        const created = this.sessions.get(info.id)!;
        created.loaded = true;
        this.emit(created, { type: 'SessionUpdated', session: info }, now);
        return { type: 'Session', session: this.snapshot(created) };
      }

      case 'GetSessionPage': {
        if (cmd.cursor !== null) throw new Error('history_changed');
        await this.load(s!);
        const snapshot = this.snapshot(s!);
        return { type: 'SessionPage', page: {
          session: { ...snapshot, history: [] },
          entries: snapshot.history.map((entry, index) => ({ ...entry, index: String(index + 1), deferred: null })),
          message_order: snapshot.messages.map(message => message.id), checkpoints: [],
          cursor: null, revision: `demo:${snapshot.info.updated_at}:${snapshot.history.length}`,
          deferred_messages: [], snapshot_ref: null,
        } };
      }
      case 'GetSessionContent':
        throw new Error('native-runtime-required');

      case 'GetSession':
        await this.load(s!);
        return { type: 'Session', session: this.snapshot(s!) };

      case 'CaptureReview':
      case 'ReviewAction':
        if (cmd.type === 'ReviewAction' && cmd.action === 'second_opinion') {
          const { evidence_id, target } = cmd.args as { evidence_id: string; target?: { agent_id?: string; model?: string } };
          this.quality.review(sid!, evidence_id, target?.model ?? this.agents.find((a) => a.id === target?.agent_id)?.name ?? 'Codex');
        }
        return { type: 'ReviewCapture', draft: this.reviewDrafts.get(sid!) ?? { comments: [] }, capture: null };

      case 'AddReviewComment': {
        const draft = this.reviewDrafts.get(sid!) ?? { comments: [] };
        this.reviewDrafts.set(sid!, { comments: [...draft.comments, cmd.comment] });
        return { type: 'ReviewDraft', draft: this.reviewDrafts.get(sid!)! };
      }

      case 'RemoveReviewComment': {
        const draft = this.reviewDrafts.get(sid!) ?? { comments: [] };
        const next = { comments: draft.comments.filter((c) => c.id !== cmd.comment_id) };
        this.reviewDrafts.set(sid!, next);
        return { type: 'ReviewDraft', draft: next };
      }

      case 'ResolveReviewComment': {
        const draft = this.reviewDrafts.get(sid!) ?? { comments: [] };
        const next = { comments: draft.comments.map((c) => c.id === cmd.comment_id ? { ...c, resolved: cmd.resolved } : c) };
        this.reviewDrafts.set(sid!, next);
        return { type: 'ReviewDraft', draft: next };
      }

      case 'SubmitReview': {
        const draft = this.reviewDrafts.get(sid!) ?? { comments: [] };
        const pending = draft.comments.filter((c) => !c.submitted);
        if (!pending.length) throw new Error('There are no new review comments to send.');
        const r = await this.handle({ type: 'SendMessage', session_id: sid!, text: `Review notes: ${pending.map((c) => c.comment).join('\n')}` });
        this.reviewDrafts.set(sid!, { comments: draft.comments.map((c) => c.submitted ? c : { ...c, submitted: true }) });
        return r;
      }

      case 'SendMessage': {
        if (!cmd.text.trim()) throw new Error('The message is empty.');
        if (s!.ctx) {
          const queue_id = this.id('q');
          s!.queue.push({ queue_id, text: cmd.text });
          this.emit(s!, { type: 'InputQueued', queue_id, text: cmd.text }, Date.now());
          if (cmd.delivery === 'now') this.sendNow(s!, queue_id);
          return { type: 'MessageAccepted', queue_id };
        }
        const reply = s!.reply(cmd.text);
        this.run(s!, async (c) => {
          c.user(cmd.text);
          await reply(c);
        });
        return { type: 'MessageAccepted', queue_id: null };
      }

      case 'CancelQueued': {
        if (!s!.queue.some((q) => q.queue_id === cmd.queue_id)) throw new Error('This message is no longer in the queue.');
        s!.queue = s!.queue.filter((q) => q.queue_id !== cmd.queue_id);
        this.emit(s!, { type: 'InputCancelled', queue_id: cmd.queue_id }, Date.now());
        return { type: 'Ok' };
      }

      case 'Stop':
        s!.ctx?.stop();
        return { type: 'Ok' };

      case 'AnswerQuestion': {
        const open = this.questions.get(cmd.session_id) ?? [];
        if (!open.some((q) => q.id === cmd.question_id)) throw new Error('This question is already closed.');
        const rest = open.filter((q) => q.id !== cmd.question_id);
        this.questions.set(cmd.session_id, rest);
        s!.info = { ...s!.info, open_questions: rest.length, ...(s!.info.state === 'waiting_for_user' && !rest.length && { state: 'running' as const }), updated_at: Date.now() };
        this.emit(s!, { type: 'QuestionClosed', question_id: cmd.question_id }, Date.now());
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'GetPushKey':
        return { type: 'PushKey', public_key: '' };

      case 'SetPushSubscription':
        return { type: 'Ok' };

      case 'ResolvePermission': {
        if (!s!.ctx && ATTENTION_REQUESTS.has(cmd.request_id)) {
          s!.info = { ...s!.info, state: 'idle', updated_at: Date.now() };
          this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
          return { type: 'Ok' };
        }
        if (!s!.ctx) throw new Error('This permission request is no longer waiting for an answer.');
        s!.ctx.resolve(cmd.request_id, cmd.decision);
        return { type: 'Ok' };
      }

      case 'SetSessionScope':
      case 'SetSessionStyle': {
        s!.info = cmd.type === 'SetSessionScope' ? { ...s!.info, scope: cmd.scope, updated_at: Date.now() } : { ...s!.info, style: cmd.style, updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'SetPermissionMode':
      case 'SetModel': {
        const model = cmd.type === 'SetModel' ? (MODELS.find((m) => m.id === cmd.model) ?? null) : null;
        s!.info =
          cmd.type === 'SetPermissionMode'
            ? { ...s!.info, permission_mode: cmd.mode, updated_at: Date.now() }
            : { ...s!.info, provider_id: cmd.provider_id, model: cmd.model, model_info: model, updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'ListProviders':
        return { type: 'Providers', providers: this.providers };

      case 'SaveProvider': {
        const p = cmd.provider;
        const id = p.id ?? this.id('provider');
        if (p.api_key) this.keys.set(id, p.api_key);
        const prev = this.providers.find((x) => x.id === id);
        const saved: ProviderInfo = {
          id,
          name: p.name,
          kind: p.kind,
          base_url: p.base_url.replace(/\/+$/, ''),
          has_api_key: p.api_key === null ? (prev?.has_api_key ?? false) : p.api_key !== '',
          extra_body: p.kind === 'venice' ? '{"venice_parameters":{"include_venice_system_prompt":false}}' : null,
          role: p.role,
        };
        this.providers = prev ? this.providers.map((x) => (x.id === id ? saved : x)) : [...this.providers, saved];
        return { type: 'Provider', provider: saved };
      }

      case 'TestProvider': {
        await new Promise((r) => setTimeout(r, 900 * this.speed));
        const p = this.providers.find((x) => x.id === cmd.provider_id);
        if (!p) throw new Error('This provider does not exist any more.');
        if (p.id === 'lmstudio') return { type: 'ProviderTest', ok: false, message: `Could not reach the provider: connection refused at ${p.base_url}` };
        if (this.keys.get(p.id)?.includes('wrong')) return { type: 'ProviderTest', ok: false, message: 'The provider rejected the API key (401): invalid api key.' };
        const count = this.modelsOf(p.id).length;
        return { type: 'ProviderTest', ok: true, message: `The provider answered with ${count} models. The API key is checked on the first chat request.` };
      }

      case 'ListModels':
        return { type: 'Models', models: this.modelsOf(cmd.provider_id) };

      case 'GetModelCatalog':
        return { type: 'ModelCatalog', catalog: this.catalog(cmd.provider_id) };

      case 'RefreshModels':
        this.catalog(cmd.provider_id);
        this.catalogs.get(cmd.provider_id)!.fetched_at = Date.now();
        return { type: 'ModelCatalog', catalog: this.catalog(cmd.provider_id) };

      case 'SetModelsEnabled': {
        this.catalog(cmd.provider_id);
        const c = this.catalogs.get(cmd.provider_id)!;
        for (const id of cmd.models ?? this.modelsOf(cmd.provider_id).map((m) => m.id)) {
          if (cmd.enabled) c.enabled.add(id);
          else c.enabled.delete(id);
        }
        return { type: 'ModelCatalog', catalog: this.catalog(cmd.provider_id) };
      }

      case 'GetSystemPrompt':
        // As the core: an external agent builds its own prompt, there is nothing to show.
        if (s?.info.engine.kind === 'agent') throw new Error(`${s.info.engine.agent_name ?? 'The agent'} builds its own system prompt. Henia does not see it and cannot change it.`);
        return { type: 'SystemPrompt', prompt: await buildPrompt(this.basePrompt, this.memory.block()) };

      case 'SetBasePrompt':
        this.basePrompt = cmd.text;
        return { type: 'Ok' };

      case 'ContinueNow':
        if (!s!.wake) throw new Error('This session is not waiting for a limit.');
        s!.wake();
        return { type: 'Ok' };

      case 'ListSecrets':
      case 'SaveSecret':
      case 'DeleteSecret':
        return this.vault.handle(cmd)!;
      case 'GetHardware':
      case 'ListSerialPorts':
      case 'OpenSerial':
      case 'CloseSerial':
      case 'WriteSerial':
      case 'SerialHistory':
      case 'StopAllHardware':
        return this.hardware.handle(cmd)!;

      case 'CancelToolWait': {
        const end = this.waits.get(cmd.wait_id);
        if (!end) throw new Error('This wait has already ended.');
        end();
        return { type: 'Ok' };
      }

      case 'CancelWait':
        if (!s!.wake) throw new Error('This session is not waiting for a limit.');
        s!.ctx?.stop();
        return { type: 'Ok' };

      case 'SetSessionAutoContinue':
        s!.info = { ...s!.info, auto_continue: cmd.auto_continue, updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };

      case 'GetLimitSettings':
        return { type: 'LimitSettings', settings: this.limitSettings };

      case 'SetLimitSettings':
        this.limitSettings = cmd.settings;
        return { type: 'Ok' };

      case 'ListSchedules':
        if (!this.armed) {
          this.armed = true;
          for (const { s: x } of [...this.schedules.values()]) this.arm(x);
        }
        return { type: 'Schedules', schedules: [...this.schedules.values()].map((x) => x.s).filter((x) => !cmd.session_id || x.session_id === cmd.session_id) };

      case 'CreateSchedule':
      case 'UpdateSchedule': {
        const n = cmd.schedule;
        const prev = cmd.type === 'UpdateSchedule' ? this.schedules.get(cmd.schedule_id)?.s : undefined;
        if (cmd.type === 'UpdateSchedule' && !prev) throw new Error('This schedule does not exist.');
        const sessionId = n.session_id || prev?.session_id || '';
        const target = this.sessions.get(sessionId);
        if (!target && n.mode !== 'new_session') throw new Error('A task that goes on in one session needs that session.');
        if (!n.prompt.trim()) throw new Error('A schedule needs a prompt.');
        const now = Date.now();
        const kind = n.kind ?? (n.every_minutes ? { type: 'every' as const, minutes: n.every_minutes } : { type: 'once' as const });
        const next_run = n.at ?? (n.delay_minutes ? now + n.delay_minutes * 60_000 : kind.type === 'every' ? now + kind.minutes * 60_000 : kind.type === 'self_paced' ? now : now + 3_600_000);
        const schedule: Schedule = task({
          ...prev,
          id: prev?.id ?? this.id('sch'),
          session_id: sessionId,
          name: n.name?.trim() || n.prompt.trim().split('\n')[0].slice(0, 48),
          prompt: n.prompt.trim(),
          kind,
          next_run,
          max_runs: n.max_runs,
          expires_at: n.expires_at,
          mode: n.mode ?? 'continue',
          chain: n.chain ?? [],
          notify: n.notify ?? true,
          done: false,
          watch: kind.type === 'event' ? { ready: true, block: null, error: null, waiting: 0, held: [] } : null,
        });
        this.arm(schedule);
        if (target) this.emit(target, { type: 'ScheduleUpdated', schedule }, now);
        else this.listeners.forEach((l) => l('', { type: 'ScheduleUpdated', schedule }));
        return { type: 'Schedule', schedule };
      }

      case 'SetSchedulePaused': {
        const entry = this.schedules.get(cmd.schedule_id);
        if (!entry) throw new Error('This schedule does not exist.');
        const schedule = { ...entry.s, paused: cmd.paused };
        this.arm(schedule);
        const owner = this.sessions.get(schedule.session_id);
        if (owner) this.emit(owner, { type: 'ScheduleUpdated', schedule }, Date.now());
        return { type: 'Schedule', schedule };
      }

      case 'GetScheduleHook':
        if (!this.schedules.has(cmd.schedule_id)) throw new Error('This schedule does not exist.');
        return { type: 'ScheduleHook', hook: { url: `http://127.0.0.1:28411/hook/${cmd.schedule_id}`, secret: (cmd.renew ? 'b' : 'a').repeat(60) + '7c1e' } };

      case 'RunScheduleNow':
        if (!this.schedules.has(cmd.schedule_id)) throw new Error('This schedule does not exist.');
        this.fireSchedule(cmd.schedule_id, true);
        return { type: 'Ok' };

      case 'PreviewDeleteSession': {
        const family = this.familyOf(s!.info.id).filter((x) => !x.info.deleted_at);
        const kids = family.slice(1);
        const ids = new Set(family.map((x) => x.info.id));
        return {
          type: 'DeletePreview',
          preview: {
            session_id: s!.info.id,
            title: s!.info.title,
            subsessions: kids.filter((x) => x.info.kind === 'subsession').length,
            subagents: kids.filter((x) => x.info.kind === 'subagent').length,
            running: family.some((x) => x.info.state === 'running' || x.info.state === 'waiting_for_user'),
            tasks: [...this.schedules.values()].filter((e) => ids.has(e.s.session_id) && e.s.mode === 'continue').length,
            unmerged: this.copies.unmergedOf(ids),
            blocked: null,
          },
        };
      }

      case 'DeleteSession': {
        if (s!.info.deleted_at) throw new Error('This session does not exist.');
        const family = this.familyOf(s!.info.id);
        const ids = new Set(family.map((x) => x.info.id));
        const unmerged = this.copies.unmergedOf(ids);
        if (unmerged.length && !cmd.force) throw new Error(`${unmerged.map((c) => `"${c.label}"`).join(', ')} hold work not merged into the project.`);
        const stamp = Date.now();
        for (const x of family) {
          x.ctx?.stop();
          x.info = { ...x.info, deleted_at: stamp };
          this.emit(x, { type: 'SessionUpdated', session: x.info }, stamp);
        }
        setTimeout(() => {
          if (s!.info.deleted_at !== stamp) return;
          for (const x of family) if (x.info.deleted_at === stamp) this.sessions.delete(x.info.id);
          this.copies.forget(ids);
        }, MOCK_UNDO_MS);
        return { type: 'SessionDeleted', undo_until: stamp + MOCK_UNDO_MS };
      }

      case 'UndoDeleteSession': {
        const stamp = s!.info.deleted_at;
        if (!stamp) throw new Error('The session is gone: it can no longer be brought back.');
        for (const x of this.familyOf(s!.info.id)) {
          if (x.info.deleted_at !== stamp) continue;
          x.info = { ...x.info, deleted_at: null };
          this.emit(x, { type: 'SessionUpdated', session: x.info }, Date.now());
        }
        return { type: 'Ok' };
      }

      case 'ArchiveSession':
      case 'UnarchiveSession': {
        if (s!.info.deleted_at) throw new Error('This session does not exist.');
        const on = cmd.type === 'ArchiveSession';
        const family = this.familyOf(s!.info.id);
        // Restoring a child brings back the sessions it is listed under.
        for (let p = s!.info.parent_id ? this.sessions.get(s!.info.parent_id) : undefined; !on && p; p = p.info.parent_id ? this.sessions.get(p.info.parent_id) : undefined) family.push(p);
        for (const x of family) {
          if (on) x.ctx?.stop();
          if (!!x.info.archived_at === on) continue;
          x.info = { ...x.info, archived_at: on ? Date.now() : null };
          this.emit(x, { type: 'SessionUpdated', session: x.info }, Date.now());
        }
        return { type: 'Ok' };
      }

      case 'RenameSession': {
        const title = cmd.title.trim();
        if (!title) throw new Error('A session needs a title.');
        s!.info = { ...s!.info, title, title_by_user: true, updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'CancelSchedule': {
        const entry = this.schedules.get(cmd.schedule_id);
        if (!entry) throw new Error('This schedule does not exist any more.');
        clearTimeout(entry.timer);
        this.schedules.delete(cmd.schedule_id);
        const owner = this.sessions.get(entry.s.session_id);
        if (owner) this.emit(owner, { type: 'ScheduleRemoved', schedule_id: cmd.schedule_id }, Date.now());
        return { type: 'Ok' };
      }

      case 'GetUsage': {
        // A session counts its own tokens and those of its children, like the core.
        const family = cmd.session_id ? [...this.sessions.values()].filter((x) => x.info.id === cmd.session_id || x.info.parent_id === cmd.session_id) : [];
        const by_session = family.map((x) => ({ key: x.info.id, label: x.info.title, totals: this.totals(x) }));
        const by_schedule = (cmd.session_id ? SCHEDULE_USAGE[cmd.session_id] : Object.values(SCHEDULE_USAGE).flat()) ?? [];
        const total = cmd.session_id ? sum(by_session.map((g) => g.totals)) : sum(BY_ENGINE.map((g) => g.totals));
        return { type: 'Usage', report: { total, by_session, by_engine: cmd.session_id ? [] : BY_ENGINE, by_model: cmd.session_id ? [] : BY_MODEL, by_day: cmd.session_id ? [] : byDay(Date.now()), by_month: [], by_schedule, by_purpose: cmd.session_id ? [] : BY_PURPOSE } };
      }

      case 'GetUsageSummary': {
        const all = [...this.sessions.values()].map((x) => x.info.state);
        return { type: 'UsageSummary', summary: { ...USAGE_SUMMARY, running_sessions: all.filter((x) => x === 'running').length, waiting_for_user: all.filter((x) => x === 'waiting_for_user' || x === 'needs_balance').length, waiting_for_limit: all.filter((x) => x === 'waiting_for_limit').length } };
      }

      case 'GetSubagentQueue':
        return { type: 'SubagentQueue', lanes: QUEUE_LANES };

      case 'GetEngineSettings':
        return { type: 'EngineSettings', settings: this.engineSettings };

      case 'SetEngineSettings':
        this.engineSettings = cmd.settings;
        return { type: 'EngineSettings', settings: cmd.settings };

      case 'GetRoles':
        return { type: 'Roles', roles: this.roles, own: false };

      case 'SetRoles':
        this.roles = cmd.roles;
        return { type: 'Roles', roles: cmd.roles, own: !!cmd.project_path };

      case 'ListEngineTargets': {
        const now = Date.now();
        const limited = s!.info.limit_wait?.engine;
        const agents = this.agents.filter((a) => a.status === 'ready').map((a) => ({
          target: { kind: 'agent' as const, agent_id: a.id, model: null },
          label: a.name,
          limited_until: limited === `agent:${a.id}` ? (s!.info.limit_wait?.until ?? null) : null,
          current: s!.info.engine.kind === 'agent' && s!.info.engine.agent_id === a.id,
        }));
        const models = this.providers.flatMap((p) =>
          this.modelsOf(p.id).slice(0, 2).map((m) => ({
            target: { kind: 'henia' as const, provider_id: p.id, model: m.id },
            label: m.name ?? m.id,
            limited_until: limited === `provider:${p.id}` ? (s!.info.limit_wait?.until ?? now + 47 * 60_000) : null,
            current: s!.info.engine.kind !== 'agent' && s!.info.provider_id === p.id && s!.info.model === m.id,
          })),
        );
        const all = [...agents, ...models];
        if (!cmd.evidence_id) return { type: 'EngineTargets', targets: all };
        // `?reviewers=none`: only the engine that wrote the change is there.
        const wrote = DEMO_EVIDENCE.find((e) => e.id === cmd.evidence_id)?.engines[0].name ?? 'Claude Code';
        const offered = new URLSearchParams(globalThis.location?.search ?? '').get('reviewers') === 'none' ? agents.filter((x) => x.label === wrote) : all;
        const first = offered.find((x) => x.label !== wrote);
        return { type: 'EngineTargets', targets: offered.map((x) => ({ ...x, author: x.label === wrote, reviewer: x === first })) };
      }

      case 'ContinueOn': {
        const now = Date.now();
        const t = cmd.target;
        const from = s!.info.engine.kind === 'agent' ? (s!.info.engine.agent_name ?? 'agent') : (s!.info.model ?? 'model');
        const fromEngine = s!.info.engine.kind === 'agent' ? `agent:${s!.info.engine.agent_id}` : `provider:${s!.info.provider_id}`;
        const to = t.kind === 'agent' ? (this.agents.find((a) => a.id === t.agent_id)?.name ?? t.agent_id) : t.kind === 'henia' ? t.model : 'inherit';
        const wait = s!.info.limit_wait;
        s!.info = {
          ...s!.info,
          ...(t.kind === 'agent' ? { engine: agentEngine(t.agent_id, false), provider_id: null, model: null, model_info: null } : t.kind === 'henia' ? { engine: { ...s!.info.engine, kind: 'henia' as const, agent_id: null, agent_name: null }, provider_id: t.provider_id, model: t.model } : {}),
          relay: wait ? { target: { kind: 'henia', provider_id: s!.info.provider_id ?? 'venice', model: s!.info.model ?? '' }, label: from, engine: fromEngine, until: wait.until } : (s!.info.relay ?? null),
          updated_at: now,
        };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, now);
        this.emit(s!, { type: 'EngineHandoff', handoff: { reason: wait ? 'limit' : 'manual', from_engine: fromEngine, from_label: from, to_engine: t.kind === 'agent' ? `agent:${t.agent_id}` : `provider:${t.kind === 'henia' ? t.provider_id : ''}`, to_label: to, package: t.kind === 'agent' ? HANDOFF_PACKAGE : '', at: now } }, now);
        s!.wake?.();
        return { type: 'Ok' };
      }

      case 'ReturnToEngine': {
        const relay = s!.info.relay;
        if (!relay) throw new Error('This session did not leave another engine.');
        const now = Date.now();
        if (relay.until == null || relay.until > now) throw new Error(`The limit of ${relay.label} has not reset yet.`);
        s!.info = { ...s!.info, ...(relay.target.kind === 'henia' ? { engine: { ...s!.info.engine, kind: 'henia' as const, agent_id: null, agent_name: null }, provider_id: relay.target.provider_id, model: relay.target.model } : {}), relay: null, updated_at: now };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, now);
        this.emit(s!, { type: 'EngineHandoff', handoff: { reason: 'return', from_engine: 'agent:codex', from_label: 'Codex', to_engine: relay.engine, to_label: relay.label, package: '', at: now } }, now);
        return { type: 'Ok' };
      }

      case 'GetLimitsPanel':
        return { type: 'LimitsPanel', panel: limitsPanel(Date.now()) };

      case 'EstimateCost': {
        const agent = s!.info.engine.kind === 'agent';
        const input = s!.info.context_tokens + Math.ceil(cmd.text.length / 4);
        const cached = Math.round(s!.info.context_tokens * 0.9);
        const price = s!.info.model_info?.input_usd ?? null;
        const out = s!.info.model_info?.output_usd ?? null;
        const usd = agent || price === null || out === null ? null : ((input - cached) * price + cached * price * 0.1 + 600 * out) / 1e6;
        return { type: 'CostEstimate', estimate: { input_tokens: input, output_tokens: 600, usd, cached_tokens: cached } };
      }

      case 'StartCompare': {
        if (cmd.targets.length < 2 || cmd.targets.length > 4) throw new Error('Compare two to four engines.');
        const host = [...this.sessions.values()][0];
        const label = (t: (typeof cmd.targets)[number]) => (t.kind === 'agent' ? (this.agents.find((a) => a.id === t.agent_id)?.name ?? t.agent_id) : t.kind === 'henia' ? t.model : 'inherit');
        const group = {
          id: this.id('cmp'),
          prompt: cmd.prompt,
          project_path: cmd.project_path,
          picked: null,
          created_at: Date.now(),
          entries: cmd.targets.map((t) => ({ session_id: this.id('s'), label: label(t), state: 'running' as const, answer: '', cost_usd: null, duration_ms: null, error: null })),
        };
        this.compares.set(group.id, group);
        group.entries.forEach((e, i) => {
          setTimeout(() => {
            const g = this.compares.get(group.id)!;
            const answer = COMPARE_ANSWERS[i % COMPARE_ANSWERS.length];
            const next = { ...g, entries: g.entries.map((x) => (x.session_id === e.session_id ? { ...x, state: 'done' as const, answer, cost_usd: [0.0042, 0.0118, 0.0007, 0.0031][i], duration_ms: [8_400, 14_900, 5_200, 11_300][i] } : x)) };
            this.compares.set(group.id, next);
            this.emit(host, { type: 'CompareUpdated', group: next }, Date.now());
          }, (600 + i * 500) * this.speed);
        });
        return { type: 'CompareGroup', group };
      }

      case 'ListCompares':
        return { type: 'CompareGroups', groups: [...this.compares.values()] };

      case 'PickCompare': {
        const g = this.compares.get(cmd.group_id);
        if (!g) throw new Error('This comparison no longer exists.');
        if (!g.entries.some((e) => e.session_id === cmd.session_id)) throw new Error('This answer is not part of the comparison.');
        const next = { ...g, picked: cmd.session_id };
        this.compares.set(g.id, next);
        return { type: 'CompareGroup', group: next };
      }

      case 'StartResearch': {
        if (!cmd.question.trim()) throw new Error('Write the question to research.');
        const created = await this.handle({ type: 'CreateSession', project_path: cmd.project_path, agent_id: null, parent_id: null, target: null });
        if (created.type !== 'Session') throw new Error('The session was not created.');
        const id = created.session.info.id;
        const r = this.sessions.get(id)!;
        r.info = { ...r.info, title: `Research: ${cmd.question.slice(0, 50)}`, permission_mode: 'plan' };
        await this.handle({ type: 'SendMessage', session_id: id, text: cmd.question, delivery: null });
        return { type: 'Session', session: this.snapshot(r) };
      }

      case 'GetLimits':
        return { type: 'Limits', limits: LIMITS };

      case 'DetectAgents':
        return { type: 'Agents', agents: this.agents };

      case 'StartAgentSignIn':
      case 'SendAgentSignInCode':
      case 'CancelAgentSignIn':
        return this.signIns.handle(cmd)!;

      case 'GetAgentRegistry':
        return { type: 'AgentRegistry', registry: { agents: REGISTRY.filter((r) => !this.agents.some((a) => a.id === r.id)), fetched_at: Date.now() } };

      case 'InstallAgent': {
        await new Promise((r) => setTimeout(r, 1500 * this.speed));
        const command = this.agents.find((a) => a.id === cmd.agent_id)?.install_command ?? REGISTRY.find((r) => r.id === cmd.agent_id)?.install_command ?? '';
        if (SETUP_SCENARIO === 'adapter') throw new Error('npm ERR! code E403: 403 Forbidden, GET https://registry.npmjs.org/@zed-industries%2fcodex-acp');
        const known = this.agents.find((a) => a.id === cmd.agent_id);
        const r = REGISTRY.find((x) => x.id === cmd.agent_id);
        this.agents = known ? this.agents.map((a) => (a.id === cmd.agent_id ? { ...a, status: 'ready' } : a)) : [...this.agents, { id: cmd.agent_id, name: r?.name ?? cmd.agent_id, status: 'ready', executable: cmd.agent_id, version: r?.version ?? null, acp: 'native', launch: null, install_command: null, login_hint: null, signed_in: null, can_sign_in: false }];
        return { type: 'AgentInstalled', command, output: 'added 1 package in 3s' };
      }

      case 'ListProviderPresets':
        return { type: 'ProviderPresets', presets: PRESETS };

      case 'ImportInventory':
        return { type: 'Inventory', items: SETUP_SCENARIO === 'none' ? [] : INVENTORY, notes: SETUP_SCENARIO === 'none' ? [] : ['GitHub comes over as an HTTP server: its sign-in stays with Claude Code, so sign in again in Connectors. Claude.ai cloud connectors live in your account, not on this computer, and are not carried over.'] };

      case 'ApplyImport':
        await new Promise((r) => setTimeout(r, 800 * this.speed));
        for (const c of cmd.choices) {
          const from = c.source === 'claude' ? 'Claude Code' : c.source === 'codex' ? 'Codex' : c.source;
          const entry = INVENTORY.find((i) => i.source === c.source && i.kind === c.kind)?.entries.find((e) => e.name === c.name);
          if (c.kind === 'mcp_servers' && !this.mcp.some((m) => m.name === c.name)) {
            const url = entry?.detail?.startsWith('http') ? entry.detail : null;
            const [command, ...args] = (entry?.detail ?? c.name).split(' ');
            const login = c.name === 'github';
            const secrets = entry?.secret_names ?? [];
            this.mcp = [...this.mcp, { id: this.id('mcp'), name: c.name, enabled: true, transport: url ? { type: url.endsWith('/sse') ? 'sse' : 'http', url } : { type: 'stdio', command, args, cwd: null }, secret_names: secrets, status: login ? 'needs_login' : secrets.length && !cmd.with_secrets ? 'failed' : 'connected', error: secrets.length && !cmd.with_secrets ? `${secrets.join(', ')} is not set: add the value in Connectors.` : null, oauth: login, signed_in: false, tools: login ? 0 : 5, resources: 0, prompts: 0, imported_from: from }];
          }
          if (c.kind === 'skills' && !this.skills.some((s) => s.name === c.name)) {
            this.skills = [...this.skills, { id: `imported:${c.name}`, name: c.name, description: entry?.detail ?? '', source: 'imported', path: `skills/imported/${c.name}/SKILL.md`, enabled: true, tokens: 900, files: 1, imported_from: from }];
          }
        }
        return {
          type: 'ImportReport',
          results: cmd.choices.map((choice) => ({ choice, outcome: 'imported', detail: choice.name === 'github' ? 'Sign in to GitHub in Henia to use it' : choice.kind === 'mcp_servers' && !cmd.with_secrets ? 'Add the secret values in Connectors' : null })),
        };

      case 'GetSandbox': {
        const own = cmd.project_path === null ? undefined : this.sandbox.get(cmd.project_path);
        return { type: 'Sandbox', view: sandboxView(own ?? this.sandbox.get(null), !!own) };
      }

      case 'SetSandbox':
        if (cmd.settings) this.sandbox.set(cmd.project_path, cmd.settings);
        else this.sandbox.delete(cmd.project_path);
        return { type: 'Ok' };

      case 'GetDelegationSettings':
        return { type: 'DelegationSettings', settings: this.delegation, project_specific: false };

      case 'SetDelegationSettings':
        this.delegation = cmd.settings;
        return { type: 'Ok' };

      case 'SendNow':
        if (!s!.queue.some((q) => q.queue_id === cmd.queue_id)) throw new Error('This message is no longer in the queue.');
        this.sendNow(s!, cmd.queue_id);
        return { type: 'Ok' };

      case 'PromoteSubagent':
        if (s!.info.kind !== 'subagent') throw new Error('This session is not a subagent.');
        s!.info = { ...s!.info, kind: 'subsession', updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };

      case 'GetAppInfo':
        return { type: 'AppInfo', info: APP_INFO };

      case 'ListPermissionRules':
        return { type: 'PermissionRules', rules: cmd.project_path ? this.rules.filter((r) => r.project_path === cmd.project_path) : this.rules };

      case 'DeletePermissionRule':
        this.rules = this.rules.filter((r) => !(r.project_path === cmd.project_path && r.rule === cmd.rule));
        return { type: 'Ok' };

      case 'SetBrowserViewport':
      case 'CaptureBrowserReview':
        throw new Error('This needs the embedded browser of Henia, which the demo data does not have.');

      case 'GetBrowser':
        return { type: 'Browser', browser: this.browser };

      case 'DownloadBrowser':
        await new Promise((r) => setTimeout(r, 1200 * this.speed));
        return this.browserChanged({ executable: 'C:\\Tools\\Henia\\data\\chromium\\chrome.exe' });

      case 'StartBrowser': {
        const r = this.browserChanged({ running: true, url: this.browser.url ?? 'https://github.com/henia-app/henia/releases/tag/v0.3.0' });
        this.global({ type: 'BrowserFrame', frame: BROWSER_FRAME, width: 1280, height: 800 });
        return r;
      }

      case 'StopBrowser':
        return this.browserChanged({ running: false });

      case 'SetBrowserControl':
        return this.browserChanged({ control: cmd.control });

      case 'BrowserInput':
        if (!this.browser.running) throw new Error('The browser is not running.');
        return this.browserChanged(cmd.input.type === 'navigate' ? { url: cmd.input.url } : {});

      case 'ListBrowserSites':
        return { type: 'BrowserSites', sites: this.sites };

      case 'ForgetBrowserSite':
        this.sites = this.sites.filter((s) => s.origin !== cmd.origin);
        return { type: 'Ok' };

      case 'ListMcpServers':
        return { type: 'McpServers', servers: this.mcp };

      case 'SaveMcpServer': {
        const input = cmd.server;
        const old = this.mcp.find((m) => m.id === input.id);
        const tr = input.transport;
        const failed = tr.type === 'stdio' ? !tr.command : !/^https?:\/\//.test(tr.url);
        const saved: McpServer = {
          id: input.id ?? this.id('mcp'),
          name: input.name,
          enabled: input.enabled,
          transport: tr,
          secret_names: input.secrets.map((x) => x.name),
          status: !input.enabled ? 'disabled' : failed ? 'failed' : old?.oauth && !old.signed_in ? 'needs_login' : 'connected',
          error: failed ? 'The server could not be started.' : null,
          oauth: old?.oauth ?? false,
          signed_in: old?.signed_in ?? false,
          tools: old?.tools ?? 4,
          resources: old?.resources ?? 0,
          prompts: old?.prompts ?? 0,
          imported_from: old?.imported_from ?? null,
        };
        this.mcp = old ? this.mcp.map((m) => (m.id === saved.id ? saved : m)) : [...this.mcp, saved];
        return { type: 'McpServer', server: saved };
      }

      case 'DeleteMcpServer':
        this.mcp = this.mcp.filter((m) => m.id !== cmd.server_id);
        return { type: 'Ok' };

      case 'ReconnectMcpServer': {
        const m = this.mcpOf(cmd.server_id);
        // In the demo a reconnect helps unless the server keeps refusing the token.
        const next: McpServer = m.id === 'mcp-sentry' ? m : { ...m, status: m.enabled ? (m.oauth && !m.signed_in ? 'needs_login' : 'connected') : 'disabled', error: null };
        this.mcp = this.mcp.map((x) => (x.id === m.id ? next : x));
        return { type: 'McpServer', server: next };
      }

      case 'ListMcpTools':
        return { type: 'McpTools', tools: MCP_TOOLS[this.mcpOf(cmd.server_id).id] ?? [] };

      case 'ListMcpResources':
        return { type: 'McpResources', resources: MCP_RESOURCES[this.mcpOf(cmd.server_id).id] ?? [] };

      case 'ReadMcpResource':
        return { type: 'McpText', text: `<resource uri="${cmd.uri}">\n# Henia\n\nAn open agent harness: run coding agents, see every step and every prompt.\n</resource>` };

      case 'ListMcpPrompts':
        return { type: 'McpPrompts', prompts: MCP_PROMPTS[this.mcpOf(cmd.server_id).id] ?? [] };

      case 'GetMcpPrompt': {
        const sql = cmd.arguments.find(([k]) => k === 'sql')?.[1];
        return { type: 'McpText', text: sql ? `Explain the plan of this query and what would make it faster:\n\n\`\`\`sql\n${sql}\n\`\`\`` : 'Summarize the schema of the database: tables, keys and how they relate.' };
      }

      case 'McpLogin': {
        const m = this.mcpOf(cmd.server_id);
        // The browser sign-in finishes a moment later, as it would for real.
        setTimeout(() => {
          this.mcp = this.mcp.map((x) => (x.id === m.id ? { ...x, signed_in: true, status: 'connected', tools: x.tools || 26, resources: x.resources, prompts: x.prompts } : x));
        }, 1500 * this.speed);
        return { type: 'McpLoginStarted', url: `https://github.com/login/oauth/authorize?client_id=henia&state=${m.id}` };
      }

      case 'McpServerIcon':
        // The demo asks no site: servers added by address show their initials.
        this.mcpOf(cmd.server_id);
        return { type: 'McpIcon', icon: null };

      case 'McpLogout':
        this.mcp = this.mcp.map((x) => (x.id === cmd.server_id ? { ...x, signed_in: false, status: 'needs_login', tools: 0 } : x));
        return { type: 'Ok' };

      case 'ListSkills':
        return { type: 'Skills', skills: this.skills };

      case 'SetSkillEnabled':
        if (!this.skills.some((s) => s.id === cmd.skill_id)) throw new Error('This skill does not exist any more.');
        this.skills = this.skills.map((s) => (s.id === cmd.skill_id ? { ...s, enabled: cmd.enabled } : s));
        return { type: 'Ok' };

      case 'GetNetworkSettings':
        return { type: 'Network', settings: this.network, address: this.network.enabled ? `192.168.1.24:${this.network.port}` : null, encrypted: false };

      case 'SetNetworkSettings':
        this.network = cmd.settings;
        return { type: 'Network', settings: this.network, address: this.network.enabled ? `192.168.1.24:${this.network.port}` : null, encrypted: false };

      case 'StartPairing': {
        if (!this.network.enabled) throw new Error('Turn on access from the local network first.');
        const code = '482913';
        return { type: 'Pairing', pairing: { code, url: `http://192.168.1.24:${this.network.port}/pair#${code}`, expires_at: Date.now() + 5 * 60_000 } };
      }

      case 'ListDevices':
        return { type: 'Devices', devices: this.devices };

      case 'RevokeDevice':
        this.devices = this.devices.filter((d) => d.id !== cmd.device_id);
        return { type: 'Ok' };

      case 'GetRemote':
        return { type: 'Remote', status: this.remote };
      case 'SetRemote':
        this.remote = { ...this.remote, settings: cmd.settings, online: cmd.settings.enabled };
        return { type: 'Remote', status: this.remote };
      case 'StartRemotePairing': {
        if (!this.remote.settings.enabled) throw new Error('Turn on remote access first.');
        const link = `${this.remote.settings.relay_url}/#pair=1.Q2xhdWRlRGVtb0NvbXB1dGVy.${'k'.repeat(43)}.${'s'.repeat(43)}`;
        return { type: 'RemotePairing', pairing: { link, expires_at: Date.now() + 5 * 60_000 } };
      }
      case 'RevokeRemoteDevice':
        this.remote = { ...this.remote, devices: this.remote.devices.filter((d) => d.id !== cmd.device_id) };
        return { type: 'Remote', status: this.remote };
      case 'SetRemoteRecoveryKey':
        return { type: 'Ok' };
      case 'ForkRemoteDevice':
        return { type: 'RemoteDeviceForked', device_id: 'f'.repeat(22), token: 't'.repeat(43) };
      case 'ForgetRemote':
        this.remote = { ...this.remote, settings: { ...this.remote.settings, enabled: false }, online: false, devices: [] };
        return { type: 'Remote', status: this.remote };

      case 'GetComputerUse':
        return { type: 'ComputerUse', status: this.computerUse };

      case 'SetComputerUse':
        this.computerUse = { ...this.computerUse, enabled: cmd.enabled };
        return { type: 'ComputerUse', status: this.computerUse };

      case 'ListAgentTypes':
        return { type: 'AgentTypes', types: this.agentTypes };

      case 'SaveAgentType': {
        // As the core: a trimmed name, built-in kinds kept as they are, saved as the user's own.
        const name = cmd.agent_type.name.trim();
        if (!name) throw new Error('A subagent type needs a name.');
        if (this.agentTypes.some((a) => a.builtin && a.name === name)) throw new Error(`\`${name}\` is a built-in type and cannot be replaced.`);
        this.agentTypes = [...this.agentTypes.filter((a) => a.name !== name), { ...cmd.agent_type, name, builtin: false }];
        return { type: 'Ok' };
      }

      case 'GetGenerationSettings':
        return { type: 'GenerationSettings', settings: this.generation };

      case 'SetGenerationSettings':
        this.generation = cmd.settings;
        return { type: 'Ok' };

      case 'GetAutoSettings':
        return { type: 'AutoSettings', settings: this.auto };

      case 'SetAutoSettings':
        this.auto = cmd.settings;
        return { type: 'Ok' };

      case 'SaveCustomAgent':
        if (!cmd.agent.command) throw new Error('The command is empty.');
        this.agents = [...this.agents.filter((a) => a.id !== cmd.agent.id), { id: cmd.agent.id, name: cmd.agent.name, status: 'ready', executable: cmd.agent.command, version: null, acp: 'native', launch: [cmd.agent.command, ...cmd.agent.args].join(' '), install_command: null, login_hint: null, signed_in: null, can_sign_in: false }];
        return { type: 'Ok' };

      case 'ListSessionModels':
        throw new Error(`The demo does not play ${cmd.type}.`);

      case 'SetAgentOption': {
        // ?slowengine: the agent takes its time, so the state of switching can be looked at.
        if (new URLSearchParams(globalThis.location?.search ?? '').has('slowengine')) await new Promise((resolve) => setTimeout(resolve, 120_000));
        const options = s!.info.engine.options.map((o) => (o.id === cmd.option_id ? { ...o, current: cmd.value } : o));
        if (!options.some((o) => o.id === cmd.option_id)) throw new Error('The agent has no such option.');
        const model = options.find((o) => o.category === 'model')?.current ?? s!.info.model;
        s!.info = { ...s!.info, engine: { ...s!.info.engine, options }, model, updated_at: Date.now() };
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'GetLastRequest':
        return { type: 'LastRequest', request: lastRequest(s!.info.model ?? '', await buildPrompt(this.basePrompt, this.memory.block())) };

      // Usage data and long-term memory: see mockPrivacy.ts.
      case 'GetTelemetry':
        return { type: 'Telemetry', telemetry: this.privacy.status() };

      case 'SetTelemetryConsent':
        this.privacy.setConsent(cmd.consent);
        return { type: 'Telemetry', telemetry: this.privacy.status() };

      case 'ResetTelemetryId':
        this.privacy.resetId();
        return { type: 'Telemetry', telemetry: this.privacy.status() };

      case 'GetTelemetrySchema':
        return { type: 'TelemetrySchema', schema: this.privacy.schema };

      case 'GetTelemetrySent':
        return { type: 'TelemetrySent', sent: this.privacy.sent() };

      case 'RecordTelemetryEvent':
        this.privacy.record(cmd.name, cmd.props);
        return { type: 'Ok' };

      case 'SetTelemetryContext':
        return { type: 'Ok' };

      case 'SetTelemetryPast':
        if (cmd.send && this.privacy.consent !== 'on') throw new Error('Usage data is off: there is nothing to send the summary with.');
        if (this.privacy.past !== 'sent') this.privacy.past = cmd.send ? 'wanted' : 'no';
        return { type: 'Telemetry', telemetry: this.privacy.status() };

      case 'GetTelemetryPast':
        return { type: 'TelemetryPast', body: this.privacy.pastBody() };

      case 'PrepareSupportDiagnostics':
        throw new Error('Diagnostic packages require the native runtime.');
      case 'GetSpaceRuntimeUpdate':
      case 'CheckSpaceRuntimeUpdate':
        if (office()) return { type: 'SpaceRuntimeUpdate', update: officeUpdate(office()!) };
        return { type: 'SpaceRuntimeUpdate', update: { epoch: '00000000000000000000000000000000', revision: 0, state: 'unsupported', target_version: '0.1.28' } };

      case 'SendSupport':
        return { type: 'Support', outcome: await this.privacy.support(cmd.request) };

      case 'GetMemory':
        return { type: 'Memory', memory: this.memory.status() };

      case 'EnableMemory':
      case 'ReconnectMemory':
        this.memory.signIn();
        return { type: 'Memory', memory: this.memory.status() };

      case 'DisableMemory':
        this.memory.state = 'off';
        return { type: 'Memory', memory: this.memory.status() };

      case 'SetMemoryPrompt':
        this.memory.text = cmd.text;
        return { type: 'Ok' };

      case 'SetMemoryInPrompt':
        this.memory.inPrompt = cmd.enabled;
        return { type: 'Ok' };

      case 'GetCompactionSettings':
        return { type: 'CompactionSettings', settings: this.compaction };

      case 'SetCompactionSettings':
        if (cmd.settings.threshold_percent < 10 || cmd.settings.threshold_percent > 95) throw new Error('The threshold must be between 10% and 95% of the window.');
        this.compaction = cmd.settings;
        return { type: 'Ok' };

      case 'CompactSession': {
        if (s!.info.engine.kind === 'agent') throw new Error('This session runs on an external agent, which manages its own context.');
        const count = s!.messages.length - 2;
        if (count < 3) throw new Error('There is not enough history to compact yet.');
        await new Promise((r) => setTimeout(r, 600));
        const before = s!.info.context_tokens;
        const after = Math.round(before / 4);
        const compaction = { id: this.id('k'), summary: COMPACT_SUMMARY, upto_message_id: '', compacted_messages: count, auto: false, model: s!.info.model, tokens_before: before, tokens_after: after };
        s!.info = { ...s!.info, context_tokens: after, updated_at: Date.now() };
        this.emit(s!, { type: 'HistoryCompacted', compaction }, Date.now());
        this.emit(s!, { type: 'SessionUpdated', session: s!.info }, Date.now());
        return { type: 'Ok' };
      }

      case 'GetWebSettings':
        return { type: 'WebSettings', web: this.web };

      case 'SetWebSettings': {
        const key = (now: boolean, next: string | null | undefined) => (next === undefined || next === null ? now : next.trim() !== '');
        this.web = { ...this.web, settings: cmd.settings, has_brave_key: key(this.web.has_brave_key, cmd.brave_key), has_tavily_key: key(this.web.has_tavily_key, cmd.tavily_key) };
        return { type: 'WebSettings', web: this.web };
      }

      case 'GetToolCallModes':
        return { type: 'ToolCallModes', modes: this.toolModes };

      case 'SetToolCallMode':
        this.toolModes = this.toolModes.filter((r) => !(r.provider_id === cmd.provider_id && r.model === (cmd.model ?? null)));
        if (cmd.mode) this.toolModes.push({ provider_id: cmd.provider_id, model: cmd.model ?? null, mode: cmd.mode });
        return { type: 'ToolCallModes', modes: this.toolModes };

      case 'EditMessage': {
        if (s!.ctx) throw new Error('Wait until the turn ends, or stop it, then try again.');
        const index = s!.messages.findIndex((m) => m.id === cmd.message_id);
        if (index < 0 || s!.messages[index].role !== 'user') throw new Error('Only your own messages can be edited.');
        this.history.fork(s!, index);
        const reply = s!.reply(cmd.text);
        this.run(s!, async (c) => {
          c.user(cmd.text);
          await reply(c);
        });
        return { type: 'Ok' };
      }

      case 'RetryMessage': {
        if (s!.ctx) throw new Error('Wait until the turn ends, or stop it, then try again.');
        const index = s!.messages.findIndex((m) => m.id === cmd.message_id);
        const user = s!.messages.slice(0, index + 1).map((m) => m.role).lastIndexOf('user');
        if (index < 0 || user < 0 || user + 1 >= s!.messages.length) throw new Error('There is no reply to ask for again.');
        const text = s!.messages[user].text;
        this.history.fork(s!, user + 1);
        this.run(s!, s!.reply(text));
        return { type: 'Ok' };
      }

      case 'SwitchBranch':
        if (s!.ctx) throw new Error('Wait until the turn ends, or stop it, then try again.');
        this.history.switch(s!, cmd.anchor, cmd.index);
        return { type: 'Session', session: this.snapshot(s!) };

      case 'GetBranches':
        return { type: 'Branches', forks: this.history.tails(s!) };

      case 'GetRewindPreview':
        await this.load(s!);
        return { type: 'RewindPreview', preview: this.history.preview(s!, cmd.message_id) };

      case 'Rewind': {
        if (s!.ctx) throw new Error('Wait until the turn ends, or stop it, then try again.');
        const preview = this.history.preview(s!, cmd.message_id);
        if (cmd.mode !== 'conversation' && !cmd.force && preview.files.some((f) => f.changed_by_hand)) throw new Error('Some files were changed after the agent edited them. Confirm to overwrite them.');
        const index = s!.messages.findIndex((m) => m.id === cmd.message_id);
        const text = s!.messages[index].text;
        if (cmd.mode !== 'code') this.history.fork(s!, index);
        return { type: 'Rewound', files: cmd.mode === 'conversation' ? [] : preview.files.map((f) => f.path), text };
      }

      case 'SearchSessions': {
        const all = [...this.sessions.values()];
        // Sessions without a live turn can be read without side effects.
        for (const x of all) if (!x.live) await this.load(x);
        return { type: 'SearchResults', hits: this.history.search(all.filter((x) => x.loaded), cmd.query), indexing: false };
      }

      case 'ListProcesses':
        return { type: 'Processes', processes: this.history.processes() };

      case 'StopProcess':
        return { type: 'Processes', processes: this.history.stop(cmd.pid) };

      case 'CleanSessionFootprint':
        return { type: 'Processes', processes: this.history.cleanSession(cmd.session_id) };

      case 'ListOrphanProcesses':
        return { type: 'OrphanProcesses', processes: this.history.leftovers() };

      case 'StopOrphanProcesses':
        return { type: 'OrphanProcesses', processes: this.history.stopLeftovers() };

      case 'CreateIsolatedSubsession':
      case 'ListWorkspaces':
      case 'GetWorkspaceDiff':
      case 'ApplyWorkspace':
      case 'DeleteWorkspace':
      case 'ListOrphanWorkspaces':
      case 'CleanOrphanWorkspaces':
      case 'GetWorkspaceSizes':
      case 'CleanWorkspaceBuild':
      case 'StartAttempts':
      case 'ListAttempts':
      case 'ApplyAttempt':
      case 'ReviseAttempt':
      case 'DiscardAttempts':
        throw new Error('Isolated copies are not part of this demo.');
      // Answered by the project and quality mocks above.
      case 'ListRules':
      case 'SetRuleEnabled':
      case 'GetProjectCard':
      case 'SaveProjectCard':
      case 'AddCardDecision':
      case 'PreviewCardSpread':
      case 'ApplyCardSpread':
      case 'GetPromises':
      case 'DeletePromise':
      case 'GetKnowledge':
      case 'SetKnowledge':
      case 'GetHooks':
      case 'SaveHooks':
      case 'TrustProjectHooks':
      case 'GetStyles':
      case 'SetStyles':
      case 'GetQuality':
      case 'SaveQuality':
      case 'TrustVerifyFile':
      case 'AcceptVisual':
      case 'GetAppLogs':
      case 'GetBoard':
      case 'ReleaseBoardClaim':
      case 'GetPullRequest':
      case 'PreparePullRequest':
      case 'SendPullRequest':
      case 'FixPullRequest':
        throw new Error('Not handled.');
    }
  }
}

/** How the core decides that an edit leaves the session's scope, for the demo. */
function scopeBreach(scope: TaskScope | null, tool: string, args: Record<string, unknown>): ScopeBreach | null {
  if (!scope || (tool !== 'edit_file' && tool !== 'write_file')) return null;
  const path = String(args.path ?? '');
  const glob = (g: string) =>
    new RegExp(`^${g.split('**').map((part) => part.split('*').map((x) => x.replace(/[.+?^${}()|[\]\\]/g, '\\$&')).join('[^/]*')).join('.*')}$`);
  const outside = scope.globs.length > 0 && !scope.globs.some((g) => glob(g).test(path));
  const lines = typeof args.content === 'string' ? args.content.split('\n').length : 4;
  const over = scope.max_changed_lines != null && scope.changed_lines + lines > scope.max_changed_lines;
  return outside || over ? { outside, lines, used: scope.changed_lines, limit: scope.max_changed_lines ?? null } : null;
}
