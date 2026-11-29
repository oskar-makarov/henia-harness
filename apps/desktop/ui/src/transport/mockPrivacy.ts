// The demo answers for usage data and long-term memory, as the core gives them.
// Screenshots pick a state with `?consent=unset|on|off` and
// `?memory=off|signing_in|connected|expired|error`.
import schemaText from '../../../../../telemetry/schema.json?raw';
import type { McpTool } from '@protocol/McpTool';
import type { MemoryState } from '@protocol/MemoryState';
import type { MemoryStatus } from '@protocol/MemoryStatus';
import type { MemoryUsage } from '@protocol/MemoryUsage';
import type { PromptBlock } from '@protocol/PromptBlock';
import type { TelemetryBatch } from '@protocol/TelemetryBatch';
import type { SupportOutcome } from '@protocol/SupportOutcome';
import type { SupportRequest } from '@protocol/SupportRequest';
import type { TelemetryConsent } from '@protocol/TelemetryConsent';
import type { TelemetryPast } from '@protocol/TelemetryPast';
import type { TelemetrySent } from '@protocol/TelemetrySent';
import type { TelemetryStatus } from '@protocol/TelemetryStatus';
import type { TelemetryValue } from '@protocol/TelemetryValue';
import { SERVER_URL } from '../lib/server';
import { emailOk } from '../lib/support';

/** How the demo server answers a message to support: `?support=sent|invalid|too_large|too_many|unreachable|failed`. */
const SUPPORT_ANSWER = new URLSearchParams(globalThis.location?.search ?? '').get('support') ?? 'sent';

/** The local day of `ms` as the summary names it. */
const dayName = (ms: number) => {
  const d = new Date(ms);
  return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
};

const params = new URLSearchParams(globalThis.location?.search ?? '');
const DECIDED = new Date(2026, 2, 3, 10, 12).getTime();
const APP = { version: '0.1.0', channel: 'stable', os: 'windows', arch: 'x86_64', portable: false, locale: 'en' };
const ENDPOINT = `${SERVER_URL}/v1/telemetry`;
const DEMO_ID = '3f6c2a9e-8b41-4d07-9a5e-1c2b7d4e9f10';
/** The events the core takes from the UI; it drops any other name without an error. */
const FROM_UI = new Set(['onboarding_step', 'onboarding_done', 'feature', 'error', 'app_start', 'app_session', 'update']);

type Ev = { name: string; at: number; props: Record<string, TelemetryValue> };
const eventJson = (e: Ev) => JSON.stringify({ name: e.name, at: e.at, props: e.props });

/** A batch as the core builds it, kept exactly as it went over the wire. */
function batch(installId: string, at: number, events: Ev[], status: number | null = 204): TelemetryBatch {
  return { at, url: ENDPOINT, body: JSON.stringify({ schema: 1, install_id: installId, sent_at: at, app: APP, events: events.map((e) => JSON.parse(eventJson(e))) }), status };
}

function demoBatches(id: string): TelemetryBatch[] {
  const hour = 3_600_000;
  const t1 = DECIDED + 2 * 24 * hour + 9 * hour;
  const t0 = DECIDED + 24 * hour + 18 * hour;
  return [
    batch(id, t1, [
      { name: 'app_start', at: t1 - 40_000, props: { cold_start_ms: 812 } },
      { name: 'session_new', at: t1 - 30_000, props: { engine: 'native', agent: 'none', provider: 'openrouter', kind: 'session' } },
      { name: 'turn_done', at: t1 - 10_000, props: { engine: 'native', provider: 'openrouter', model: 'anthropic/claude-sonnet-5.5', seconds: 18, tool_calls: 4, tokens_in: 12840, tokens_out: 913, outcome: 'ok', queued: 1, send_now: 0 } },
      { name: 'tool_use', at: t1 - 10_000, props: { tool: 'edit', count: 3, failed: 0 } },
    ]),
    batch(id, t0, [
      { name: 'settings_daily', at: t0 - 5_000, props: { theme: 'dark', default_mode: 'ask', close_to_tray: true, auto_update: true, providers: 1, agents: 1, mcp_servers: 3, skills: 4, memory: false, remote_access: false } },
      { name: 'error', at: t0 - 3_000, props: { area: 'provider', code: 'http_429' } },
    ], null),
  ];
}

const fromUrl = <T extends string>(name: string, values: readonly T[]): T | undefined => values.find((v) => v === params.get(name));

/** Usage data as the core keeps it: the choice, the id, the queue and the log of batches. */
export class MockPrivacy {
  consent: TelemetryConsent;
  install_id: string | null;
  decided_at: number | null;
  pending: Ev[];
  batches: TelemetryBatch[];
  past: TelemetryPast = 'no';
  readonly schema = schemaText;

  constructor(start: TelemetryConsent = fromUrl('consent', ['unset', 'on', 'off'] as const) ?? 'unset') {
    this.consent = start;
    this.install_id = start === 'on' ? DEMO_ID : null;
    this.decided_at = start === 'unset' ? null : DECIDED;
    this.pending = start === 'on' ? [
      { name: 'feature', at: DECIDED + 3 * 86_400_000, props: { name: 'theme_switch' } },
      { name: 'permission', at: DECIDED + 3 * 86_400_000 + 60_000, props: { mode: 'ask', tool: 'shell', decision: 'once' } },
    ] : [];
    this.batches = start === 'on' ? demoBatches(DEMO_ID) : [];
  }

  status(): TelemetryStatus {
    return { consent: this.consent, install_id: this.install_id, pending: this.pending.length, last_sent_at: this.batches.find((b) => b.status !== null)?.at ?? null, decided_at: this.decided_at, past: this.past };
  }
  /** The demo summary of past usage: a few days of work before the yes, counts only. */
  pastBody(): string {
    const yes = this.consent === 'on' && this.decided_at ? this.decided_at : Date.now();
    const day = (back: number) => dayName(yes - back * 86_400_000);
    const days = [
      { date: day(9), sessions: 2, turns: 14, engines: { acp: 14 }, models: { custom: 14 } },
      { date: day(6), sessions: 1, turns: 5, engines: { native: 5 }, models: { 'anthropic/claude-sonnet-5.5': 5 } },
      { date: day(2), sessions: 3, turns: 22, engines: { native: 18, acp: 4 }, models: { 'anthropic/claude-sonnet-5.5': 18, custom: 4 } },
      { date: day(1), turns: 3, engines: { native: 3 }, models: { custom: 3 } },
    ];
    return JSON.stringify({ install_id: this.install_id, days });
  }
  /** A message to support as the core and the demo server would take it. */
  async support(r: SupportRequest): Promise<SupportOutcome> {
    if (!r.name.trim()) return { result: 'invalid', field: 'name', error: 'A name of 1 to 100 characters is needed.' };
    if (!emailOk(r.email)) return { result: 'invalid', field: 'email', error: 'A valid email address is needed.' };
    await new Promise((done) => setTimeout(done, 700));
    // The core does the proof of work the server asks for, about a second.
    switch (SUPPORT_ANSWER) {
      case 'invalid': return { result: 'invalid', field: 'email', error: 'email is not valid' };
      case 'too_large': return { result: 'too_large' };
      case 'too_many': return { result: 'too_many' };
      case 'unreachable': return { result: 'unreachable' };
      case 'failed': return { result: 'failed', status: 500 };
      default: return { result: 'sent', id: 'HN-4821' };
    }
  }
  sent(): TelemetrySent {
    return { pending: this.pending.map(eventJson), batches: this.batches.slice() };
  }
  /** On makes a new id; off deletes the id, the queue and the log of what was sent. */
  setConsent(consent: TelemetryConsent) {
    this.consent = consent;
    this.decided_at = Date.now();
    this.install_id = consent === 'on' ? crypto.randomUUID() : null;
    if (consent !== 'on') this.past = 'no';
    this.pending = [];
    this.batches = [];
  }
  resetId() {
    if (this.consent !== 'on') return;
    this.install_id = crypto.randomUUID();
    this.pending = [];
    this.batches = [];
  }
  record(name: string, props: [string, TelemetryValue][]) {
    if (this.consent === 'on' && FROM_UI.has(name)) this.pending.push({ name, at: Date.now(), props: Object.fromEntries(props) });
  }
}

const MEMORY_DEFAULT = `You have long-term memory through the memory tools. It keeps facts, decisions and preferences across sessions and projects.
Before a task, search memory for what is known about this project. Save decisions and facts as you learn them, one entry each.
Never save secrets such as keys, passwords or tokens.`;

const tool = (name: string, description: string, read_only: boolean): McpTool => ({ name, full_name: `mcp__memory__${name}`, description, read_only });
const TOOLS = [
  tool('memory_search', 'Find entries by meaning and keywords.', true),
  tool('memory_get', 'Read entries in full by id.', true),
  tool('memory_save', 'Save a fact, a decision or a preference.', false),
  tool('memory_update', 'Change an entry.', false),
];

const PLAN = { plan: 'free', plan_name: 'Free', warn_at: 0.8, upgrade_url: 'https://gaim.tech/pricing', updated_at: '2026-03-12T14:30:00Z' };
/** The records and limit `memory_usage` reports, by `?memusage=`; none: an older server without the tool. */
const USAGES: Record<string, MemoryUsage> = {
  normal: { ...PLAN, records_used: 312, records_limit: 1000, over_limit: false },
  near: { ...PLAN, records_used: 812, records_limit: 1000, over_limit: false },
  full: { ...PLAN, records_used: 1000, records_limit: 1000, over_limit: true },
  unlimited: { ...PLAN, plan: 'team', plan_name: 'Team', records_used: 4210, records_limit: null, over_limit: false, upgrade_url: null },
};

/** Long-term memory as the core keeps it; a sign-in ends a moment after it starts. */
export class MockMemory {
  state: MemoryState;
  usage: MemoryUsage | null = USAGES[params.get('memusage') ?? ''] ?? null;
  text: string | null = null;
  inPrompt = true;

  constructor(
    private readonly speed = 1,
    start: MemoryState = fromUrl('memory', ['off', 'signing_in', 'connected', 'expired', 'error'] as const) ?? 'off',
  ) {
    this.state = start;
  }

  status(): MemoryStatus {
    return {
      state: this.state,
      error: this.state === 'error' ? 'gaim.tech answered 503 Service Unavailable.' : null,
      url: 'https://gaim.tech/mcp',
      sign_in_url: this.state === 'signing_in' ? 'https://gaim.tech/oauth/authorize?client_id=henia' : null,
      tools: this.state !== 'connected' ? [] : this.usage ? [...TOOLS, tool('memory_usage', 'The records of the plan and its limit.', true)] : TOOLS,
      prompt: this.text ?? MEMORY_DEFAULT,
      default_prompt: MEMORY_DEFAULT,
      in_prompt: this.inPrompt,
      usage: this.state === 'connected' ? this.usage : null,
    };
  }
  /** Starts the sign-in, as Connect and Sign in again do. */
  signIn() {
    this.state = 'signing_in';
    setTimeout(() => {
      if (this.state === 'signing_in') this.state = 'connected';
    }, 1500 * this.speed);
  }
  /** The block of the system prompt while memory is connected and the block is on. */
  block(): PromptBlock | null {
    return this.state === 'connected' && this.inPrompt ? { id: 'memory', title: 'Long-term memory', source: null, text: this.text ?? MEMORY_DEFAULT } : null;
  }
}
