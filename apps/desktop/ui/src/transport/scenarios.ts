// Mock data: the session from the design system plus short scenarios for errors,
// a question, markdown and an optional long transcript. Real protocol shapes only.
import { attentionSessions } from './demoAttention';
import { evidenceFailed, evidenceNone, evidenceOld, evidencePassed, WIDE_FAILURE } from './demoEvidence';
import type { LimitWait, ModelInfo, PlanItem, PlanStatus, PromptBlock, ProviderInfo, RawRequest, Schedule, SessionInfo, SystemPromptView, ToolResult, UsageTotals } from '../protocol/types';
import type { UsageGroup } from '@protocol/UsageGroup';
import type { AgentInfo } from '@protocol/AgentInfo';
import type { Limits } from '@protocol/Limits';
import type { UsageSummary } from '@protocol/UsageSummary';
import type { ProviderPreset } from '@protocol/ProviderPreset';
import type { AppInfo } from '@protocol/AppInfo';
import type { AgentType } from '@protocol/AgentType';
import type { CompareEntry } from '@protocol/CompareEntry';
import type { CompareGroup } from '@protocol/CompareGroup';
import type { Device } from '@protocol/Device';
import type { GeneratedImage } from '@protocol/GeneratedImage';
import { demoImage } from '../lib/demoImages';
import type { AppTarget } from '@protocol/AppTarget';
import type { McpServer } from '@protocol/McpServer';
import type { McpTool } from '@protocol/McpTool';
import type { McpResource } from '@protocol/McpResource';
import type { McpPrompt } from '@protocol/McpPrompt';
import type { Skill } from '@protocol/Skill';
import type { RegistryAgent } from '@protocol/RegistryAgent';
import type { InventoryItem } from '@protocol/InventoryItem';
import type { MockSession, Script } from './mock';
import { HARDWARE_DEMO, hardwareHistory, hardwareLive } from './mockHardware';
import { demoLogs } from './mockQuality';

export const PROJECT = 'C:\\dev\\henia';
export const PROJECTS = [PROJECT, 'C:\\dev\\henia-site'];

const VENICE_EXTRA = '{"venice_parameters":{"include_venice_system_prompt":false}}';

export const PROVIDERS: ProviderInfo[] = [
  { id: 'venice', name: 'Venice', kind: 'venice', base_url: 'https://api.venice.ai/api/v1', has_api_key: true, extra_body: VENICE_EXTRA, role: 'chat' },
  { id: 'ollama', name: 'Ollama', kind: 'openai_compatible', base_url: 'http://localhost:11434/v1', has_api_key: false, extra_body: null, role: 'chat' },
  { id: 'lmstudio', name: 'LM Studio', kind: 'openai_compatible', base_url: 'http://localhost:1234/v1', has_api_key: false, extra_body: null, role: 'chat' },
  { id: 'aggregator', name: 'Aggregator', kind: 'openai_compatible', base_url: 'https://aggregator.example/api/v1', has_api_key: true, extra_body: null, role: 'chat' },
];

const model = (id: string, context: number, tools: boolean | null, input: number | null, output: number | null, extra: Partial<ModelInfo> = {}): ModelInfo => ({
  id, name: null, context_length: context, max_completion_tokens: null, supports_tools: tools, supports_vision: false,
  supports_reasoning: false, input_usd: input, output_usd: output, uncensored: null, ...extra,
});

export const MODELS_BY_PROVIDER: Record<string, ModelInfo[]> = {
  venice: [
    model('qwen3-coder', 256_000, true, 0.75, 3),
    model('deepseek-v3.2', 128_000, true, 0.4, 1, { supports_reasoning: true }),
    model('glm-4.6', 200_000, true, 0.85, 2.75, { supports_vision: true }),
    model('llama-3.3-70b', 128_000, null, 0.7, 2.8),
    model('mistral-small-3.2', 128_000, false, 0.15, 0.6, { supports_vision: true }),
  ],
  ollama: [model('qwen2.5-coder:32b', 32_000, true, null, null)],
  // An aggregator with hundreds of models, to keep the model screen fast at that size.
  aggregator: Array.from({ length: 520 }, (_, i) =>
    model(`${['acme', 'nova', 'zen', 'orbit'][i % 4]}/model-${String(i).padStart(3, '0')}`, [8, 32, 128, 200][i % 4] * 1000, i % 5 === 0 ? false : i % 7 === 0 ? null : true, (i % 9) / 4, (i % 9) / 2, {
      supports_vision: i % 3 === 0,
      supports_reasoning: i % 4 === 1,
    }),
  ),
};
export const MODELS = Object.values(MODELS_BY_PROVIDER).flat();

// ---------- Spend, limits, agents ----------

const totals = (requests: number, input_tokens: number, output_tokens: number, cost_usd: number, unknown_cost_requests = 0): UsageTotals => ({ requests, input_tokens, output_tokens, reasoning_tokens: 0, cached_tokens: 0, cost_usd, unknown_cost_requests, cache_write_tokens: 0, cache_saved_usd: 0, routed_saved_usd: 0 });

/** Spend of today and this month over all engines. */
export const USAGE_SUMMARY: UsageSummary = { today: totals(41, 1_240_000, 62_000, 1.84), month: totals(612, 18_400_000, 910_000, 23.17, 12), running_sessions: 0, waiting_for_user: 0, waiting_for_limit: 0 };

/** What each provider spent so far, by engine key. A local server reports no dollars. */
export const BY_ENGINE: UsageGroup[] = [
  { key: 'provider:venice', label: 'Venice', totals: totals(540, 16_100_000, 820_000, 21.9) },
  { key: 'provider:ollama', label: 'Ollama', totals: totals(60, 1_900_000, 70_000, 0, 60) },
  { key: 'agent:claude-code', label: 'Claude Code', totals: totals(12, 400_000, 20_000, 0, 12) },
];

/** Two weeks of spend, newest first, and the models it went to. */
export function byDay(now: number): UsageGroup[] {
  const day = (i: number) => {
    const d = new Date(now - i * 86_400_000);
    return `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
  };
  const spend = [3.12, 4.8, 0.4, 0, 6.25, 2.9, 1.75, 5.1, 3.3, 0.9, 0, 2.2, 4.05, 1.4];
  return spend.map((usd, i) => ({ key: day(i), label: null, totals: totals(Math.round(usd * 9 + (usd ? 3 : 0)), Math.round(usd * 700_000), Math.round(usd * 36_000), usd, usd ? 0 : 0) }));
}

export const BY_PURPOSE: UsageGroup[] = [
  { key: 'chat', label: null, totals: totals(560, 17_200_000, 860_000, 21.6) },
  { key: 'compaction', label: null, totals: totals(6, 420_000, 12_000, 0.38) },
  { key: 'done gate', label: null, totals: totals(14, 640_000, 21_000, 0.62) },
  { key: 'auto judge', label: null, totals: totals(48, 310_000, 9_000, 0.21) },
  { key: 'image generation', label: null, totals: totals(4, 0, 0, 0.16) },
];

export const BY_MODEL: UsageGroup[] = [
  { key: 'venice|qwen3-coder', label: 'qwen3-coder', totals: totals(410, 12_800_000, 640_000, 17.4) },
  { key: 'venice|deepseek-v3.2', label: 'deepseek-v3.2', totals: totals(130, 3_300_000, 180_000, 4.5) },
  { key: 'ollama|qwen2.5-coder:32b', label: 'qwen2.5-coder:32b', totals: totals(60, 1_900_000, 70_000, 0, 60) },
];

/** Venice reports its balance and rate limits; agents over ACP report none today. */
export const LIMITS: Limits = {
  providers: [{ provider_id: 'venice', balance_usd: 41.2, balance_diem: null, requests_limit: 300n, requests_remaining: 118n, tokens_limit: null, tokens_remaining: null, requests_reset: 'in 2 hr 14 min', tokens_reset: null, updated_at: Date.now() - 4 * 60_000 }],
  agents: [
    { agent_id: 'claude-code', name: 'Claude Code', status: 'not_reported', context_used: 48_000n, context_size: 200_000n, note: '' },
    { agent_id: 'codex', name: 'Codex', status: 'not_reported', context_used: null, context_size: null, note: '' },
  ],
};

/** External agents found on this machine. */
export const AGENTS: AgentInfo[] = [
  { id: 'claude-code', name: 'Claude Code', status: 'ready', executable: 'claude', version: '2.3.1', acp: 'adapter', launch: 'npx @zed-industries/claude-code-acp', install_command: null, login_hint: 'Sign in by running `claude auth login` in a terminal.', signed_in: true, can_sign_in: true },
  { id: 'codex', name: 'Codex', status: 'ready', executable: 'codex', version: '0.48.0', acp: 'adapter', launch: 'npx @zed-industries/codex-acp', install_command: null, login_hint: 'Sign in by running `codex login` in a terminal.', signed_in: true, can_sign_in: true },
  { id: 'gemini', name: 'Gemini CLI', status: 'not_installed', executable: null, version: null, acp: 'native', launch: null, install_command: 'npm install -g @google/gemini-cli', login_hint: null, signed_in: null, can_sign_in: false },
];

// ---------- About ----------

export const APP_INFO: AppInfo = {
  core_version: '0.1.0',
  protocol_version: 7,
  data_path: 'C:\\Tools\\Henia\\data',
  portable: true,
  os: 'windows',
  harnesses: [
    { id: 'claude-code', name: 'Claude Code', executable: 'C:\\Users\\dev\\AppData\\Roaming\\npm\\claude.cmd', version: '2.3.1' },
    { id: 'codex', name: 'Codex', executable: 'C:\\Users\\dev\\AppData\\Roaming\\npm\\codex.cmd', version: '0.48.0' },
    { id: 'gemini', name: 'Gemini CLI', executable: null, version: null },
  ],
};

export const AGENT_TYPES: AgentType[] = [
  { name: 'general', description: 'Any task that needs its own context: research, a fix, a refactor', instructions: '', target: null, tools: null, read_only: false, builtin: true },
  { name: 'explore', description: 'Finds where things are and reports back, never edits', instructions: '', target: null, tools: null, read_only: true, builtin: true },
  { name: 'review', description: 'Reviews a diff for bugs and risky changes', instructions: 'Report only real problems, most severe first.', target: { kind: 'agent', agent_id: 'codex', model: null }, tools: null, read_only: true, builtin: false },
];

export const DEVICES: Device[] = [
  { id: 'dev-1', name: 'Pixel 9', paired_at: Date.now() - 6 * 86_400_000, last_seen: Date.now() - 25 * 60_000 },
  { id: 'dev-2', name: 'iPad', paired_at: Date.now() - 20 * 86_400_000, last_seen: null },
];

// ---------- Connectors and skills ----------

const server = (p: Partial<McpServer> & Pick<McpServer, 'id' | 'name' | 'transport'>): McpServer => ({ enabled: true, secret_names: [], status: 'connected', error: null, oauth: false, signed_in: false, tools: 0, resources: 0, prompts: 0, imported_from: null, ...p });

export const MCP_SERVERS: McpServer[] = [
  server({ id: 'mcp-fs', name: 'filesystem', transport: { type: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', '.'], cwd: null }, tools: 9, resources: 2, prompts: 0 }),
  server({ id: 'mcp-pg', name: 'postgres', transport: { type: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-postgres'], cwd: null }, secret_names: ['DATABASE_URL'], tools: 3, resources: 1, prompts: 2, imported_from: 'Claude Code' }),
  server({ id: 'mcp-gh', name: 'github', transport: { type: 'http', url: 'https://api.githubcopilot.com/mcp/' }, status: 'needs_login', oauth: true, imported_from: 'Claude Code' }),
  server({ id: 'mcp-sentry', name: 'sentry', transport: { type: 'sse', url: 'https://mcp.sentry.dev/sse' }, secret_names: ['Authorization'], status: 'failed', error: 'HTTP 401 Unauthorized: the token was rejected by mcp.sentry.dev.\nThe server closed the connection after the handshake.' }),
  server({ id: 'mcp-pw', name: 'playwright', transport: { type: 'stdio', command: 'npx', args: ['@playwright/mcp@latest'], cwd: null }, enabled: false, status: 'disabled' }),
];

export const MCP_TOOLS: Record<string, McpTool[]> = {
  'mcp-fs': ['read_file', 'read_multiple_files', 'list_directory', 'directory_tree', 'search_files', 'get_file_info', 'write_file', 'edit_file', 'move_file'].map((name, i) => ({ name, full_name: `mcp__filesystem__${name}`, description: i < 6 ? 'Reads from the allowed folders' : 'Changes files in the allowed folders', read_only: i < 6 })),
  'mcp-pg': [
    { name: 'query', full_name: 'mcp__postgres__query', description: 'Runs a read-only SQL query', read_only: true },
    { name: 'list_tables', full_name: 'mcp__postgres__list_tables', description: 'Lists the tables of a schema', read_only: true },
    { name: 'describe_table', full_name: 'mcp__postgres__describe_table', description: 'Columns, types and indexes of a table', read_only: true },
  ],
};

export const MCP_RESOURCES: Record<string, McpResource[]> = {
  'mcp-fs': [
    { uri: 'file:///C:/dev/henia/README.md', name: 'README.md', description: 'The project readme', mime_type: 'text/markdown' },
    { uri: 'file:///C:/dev/henia/Cargo.toml', name: 'Cargo.toml', description: null, mime_type: 'text/x-toml' },
  ],
  'mcp-pg': [{ uri: 'postgres://shop/orders/schema', name: 'orders schema', description: 'Columns of the orders table', mime_type: 'application/json' }],
};

export const MCP_PROMPTS: Record<string, McpPrompt[]> = {
  'mcp-pg': [
    { name: 'explain_query', description: 'Explains a query plan', arguments: [{ name: 'sql', description: 'SELECT * FROM orders WHERE ...', required: true }] },
    { name: 'schema_overview', description: 'Summarizes the database schema', arguments: [] },
  ],
};

export const SKILLS: Skill[] = [
  { id: 'project:release-checklist', name: 'release-checklist', description: 'Steps before tagging a release of this repository', source: 'project', path: '.henia/skills/release-checklist/SKILL.md', enabled: true, tokens: 640, files: 1, imported_from: null },
  { id: 'henia:commit-messages', name: 'commit-messages', description: 'Writes commit messages in the style of the repository', source: 'henia', path: 'skills/commit-messages/SKILL.md', enabled: true, tokens: 420, files: 0, imported_from: null },
  { id: 'henia:code-review', name: 'code-review', description: 'Reviews a diff for bugs, most severe first', source: 'henia', path: 'skills/code-review/SKILL.md', enabled: true, tokens: 1_150, files: 2, imported_from: null },
  { id: 'imported:release-notes', name: 'release-notes', description: 'Drafts release notes from merged pull requests', source: 'imported', path: 'skills/imported/release-notes/SKILL.md', enabled: true, tokens: 880, files: 1, imported_from: 'Claude Code' },
  { id: 'imported:pdf', name: 'pdf', description: 'Reads and fills PDF forms', source: 'imported', path: 'skills/imported/pdf/SKILL.md', enabled: false, tokens: 2_400, files: 6, imported_from: 'Claude Code' },
];

// ---------- First run ----------

/** What the first run finds, for screenshots: `?setup=none`, `login` or `adapter`. */
export const SETUP_SCENARIO = new URLSearchParams(globalThis.location?.search ?? '').get('setup');

export const PRESETS: ProviderPreset[] = [
  { kind: 'venice', name: 'Venice', base_url: 'https://api.venice.ai/api/v1', needs_api_key: true, key_url: 'https://venice.ai/settings/api', extra_body: null, note: 'Private, uncensored models' },
  { kind: 'openrouter', name: 'OpenRouter', base_url: 'https://openrouter.ai/api/v1', needs_api_key: true, key_url: 'https://openrouter.ai/keys', extra_body: null, note: 'Hundreds of models behind one key' },
  { kind: 'openai', name: 'OpenAI', base_url: 'https://api.openai.com/v1', needs_api_key: true, key_url: 'https://platform.openai.com/api-keys', extra_body: null, note: null },
  { kind: 'anthropic', name: 'Anthropic', base_url: 'https://api.anthropic.com/v1', needs_api_key: true, key_url: 'https://console.anthropic.com/settings/keys', extra_body: null, note: null },
  { kind: 'openai_compatible', name: 'Other address', base_url: '', needs_api_key: false, key_url: null, extra_body: null, note: 'Ollama, LM Studio or any OpenAI compatible server' },
];

export const REGISTRY: RegistryAgent[] = [
  { id: 'gemini', name: 'Gemini CLI', version: '0.9.0', description: "Google's agent in the terminal", repository: null, icon: null, distribution: ['npx'], install_command: 'npm install -g @google/gemini-cli', installed: false },
  { id: 'qwen-code', name: 'Qwen Code', version: '0.2.1', description: 'An agent tuned for Qwen coder models', repository: null, icon: null, distribution: ['npx'], install_command: 'npm install -g @qwen-code/qwen-code', installed: false },
  { id: 'opencode', name: 'opencode', version: '0.14.2', description: 'An open source agent for any provider', repository: null, icon: null, distribution: ['binary'], install_command: null, installed: false },
];

export const INVENTORY: InventoryItem[] = [
  { source: 'claude', kind: 'mcp_servers', path: '~/.claude.json', entries: [
    { name: 'github', note: 'Sign in to GitHub in Henia after the import', detail: 'https://api.githubcopilot.com/mcp', secret_names: [] },
    { name: 'postgres', note: null, detail: 'npx @modelcontextprotocol/server-postgres', secret_names: ['DATABASE_URL'] },
  ] },
  { source: 'codex', kind: 'mcp_servers', path: '~/.codex/config.toml', entries: [{ name: 'linear', note: null, detail: 'https://mcp.linear.app/sse', secret_names: ['LINEAR_API_KEY'] }] },
  { source: 'claude', kind: 'skills', path: '~/.claude/skills', entries: [
    { name: 'release-notes', note: null, detail: 'Drafts release notes from merged pull requests', secret_names: [] },
    { name: 'pdf', note: null, detail: 'Reads and fills PDF forms', secret_names: [] },
  ] },
  { source: 'project', kind: 'instructions', path: 'CLAUDE.md', entries: [{ name: 'CLAUDE.md', note: null, detail: '3.1 KB', secret_names: [] }] },
];

// ---------- System prompt ----------

const DEFAULT_BASE = `You are a coding agent working in the user's project through Henia.
Work in small steps. Read before you edit. Run the tests you touch.

Ask before any command that deletes data, rewrites git history or
reaches the network outside the allowed hosts.

When a turn ends, say what changed, what was verified and what was not.`;

export async function buildPrompt(base: string | null, memory: PromptBlock | null = null): Promise<SystemPromptView> {
  const blocks: PromptBlock[] = [
    { id: 'base', title: 'Base prompt', source: null, text: base ?? DEFAULT_BASE },
    ...(memory ? [memory] : []),
    { id: 'project', title: 'Project instructions', source: 'AGENTS.md', text: '# henia-core\nRust workspace. Format with cargo fmt, lint with clippy -D warnings.\nPublic protocol types live in crates/henia-protocol and must stay backward compatible.' },
    { id: 'environment', title: 'Environment', source: null, text: `Working directory: ${PROJECT}\nPlatform: windows x86_64\nDate: 2026-11-13\nPermission mode: ask` },
  ];
  const text = blocks.map((b) => b.text).join('\n\n');
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text)));
  const sha256 = [...digest].map((b) => b.toString(16).padStart(2, '0')).join('');
  return { blocks, text, token_estimate: Math.round(text.length / 4), sha256, last_sent_sha256: sha256 };
}

export function lastRequest(modelId: string, prompt: SystemPromptView): RawRequest {
  return {
    url: 'https://api.venice.ai/api/v1/chat/completions',
    headers: [['Content-Type', 'application/json'], ['Authorization', 'Bearer ********']],
    body: JSON.stringify(
      {
        model: modelId,
        stream: true,
        venice_parameters: { include_venice_system_prompt: false },
        messages: [
          { role: 'system', content: prompt.text },
          { role: 'user', content: 'Looks right. Run the whole workspace suite, then push the branch.' },
        ],
        tools: '[9 tool definitions]',
      },
      null,
      2,
    ),
  };
}

// ---------- Helpers ----------

const text = (body: string): ToolResult => ({ kind: 'text', text: body });
export const output = (body: string, exit_code = 0): ToolResult => ({ kind: 'command', output: body, exit_code, timed_out: false, truncated: false });

/** A unified diff from a compact body: "@@ header", " context", "+added", "-deleted". */
function diff(path: string, body: string): ToolResult {
  const created = body.startsWith('@@ -0,0');
  return { kind: 'diff', path, diff: `--- ${created ? '/dev/null' : `a/${path}`}\n+++ b/${path}\n${body}` };
}

const plan = (...rows: [string, PlanStatus][]): PlanItem[] => rows.map(([content, status]) => ({ content, status }));

// ---------- The session from the design system ----------

const RUNNER = 'crates/core/src/session/runner.rs';

const QUEUE_PLAN = (tests: PlanStatus, push: PlanStatus) =>
  plan(
    ['Locate where input is dropped', 'completed'],
    ['Add a bounded InputQueue', 'completed'],
    ['Wire the queue into SessionRunner', 'completed'],
    ['Unit tests for queue and runner', 'completed'],
    ['Run the full workspace suite', tests],
    ['Push branch feat/session-queue', push],
  );

const queueTurn1: Script = async (c) => {
  c.user('The runner drops user input that arrives while a tool call is in flight. Add a proper queue: messages sent mid-turn should be held and delivered after the current step. Keep the wire protocol backward compatible.');
  await c.say('I will start by reading how the runner handles input today, then check whether this was already reported.');
  await c.tool('read_file', { path: RUNNER }, text(`impl SessionRunner {
    /// Entry point for input coming from the UI or a remote client.
    async fn on_user_input(&mut self, input: UserInput) {
        if self.step_in_flight() {
            tracing::warn!("input dropped: step in flight");
            return;
        }
        self.begin_turn(input).await;
    }`));
  await c.tool('grep', { pattern: 'input dropped', path: 'crates/' }, text('crates/core/src/session/runner.rs:116:            tracing::warn!("input dropped: step in flight");'), 500);
  await c.say(`### What I found
Input is discarded in \`SessionRunner::on_user_input\` whenever \`step_in_flight()\` is true. The fix has three parts:

- a bounded \`InputQueue\` that hands out a ticket for every held message;
- two new events, \`InputQueued\` and \`InputRejected\`, so older clients simply ignore them;
- draining the queue when a step ends, in FIFO order.

\`\`\`rust crates/core/src/session/queue.rs
pub struct InputQueue {
    pending: VecDeque<QueuedInput>,
    capacity: usize,
}

impl InputQueue {
    /// Holds input that arrives while a step is in flight.
    pub fn push(&mut self, input: UserInput) -> Result<QueueTicket, QueueFull> {
        if self.pending.len() >= self.capacity {
            return Err(QueueFull);
        }
        let ticket = QueueTicket::next();
        self.pending.push_back(QueuedInput { ticket, input });
        Ok(ticket)
    }
}
\`\`\``);
  await c.tool('write_file', { path: 'crates/core/src/session/queue.rs' }, diff('crates/core/src/session/queue.rs', `@@ -0,0 +1,6 @@
+use std::collections::VecDeque;
+
+pub struct InputQueue {
+    pending: VecDeque<QueuedInput>,
+    capacity: usize,
+}`));
  await c.tool('edit_file', { path: RUNNER }, diff(RUNNER, `@@ -114,7 +114,10 @@ impl SessionRunner
     async fn on_user_input(&mut self, input: UserInput) {
         if self.step_in_flight() {
-            tracing::warn!("input dropped: step in flight");
+            match self.queue.push(input) {
+                Ok(ticket) => self.emit(Event::InputQueued { ticket }),
+                Err(QueueFull) => self.emit(Event::InputRejected),
+            }
             return;
         }
@@ -171,6 +174,12 @@
     fn on_step_end(&mut self) {
+        if let Some(next) = self.queue.pop() {
+            self.emit(Event::InputDelivered {
+                ticket: next.ticket,
+            });
+            self.pending_turn = Some(next.input);
+        }
         self.state = RunnerState::Idle;`));
  await c.tool('shell', { command: 'cargo test -p henia-core queue' }, output(`   Compiling henia-core v0.3.0 (crates/core)
    Finished \`test\` profile [unoptimized + debuginfo] target(s) in 3.84s
     Running unittests src/lib.rs

running 5 tests
test session::queue::tests::push_returns_ticket ... ok
test session::queue::tests::rejects_when_full ... ok
test session::queue::tests::drains_in_fifo_order ... ok
test session::runner::tests::input_mid_step_is_queued ... ok
test session::runner::tests::queued_input_starts_next_turn ... ok

test result: ok. 5 passed; 0 failed; 0 ignored; finished in 0.21s`), 4200);
  await c.say('**Input sent mid-step is now queued** and delivered when the step ends. Older clients ignore the new events. Not done yet: the full workspace suite and the protocol docs.');
  await c.finish();
};

const queueTurn2: Script = async (c) => {
  await c.say(
    'Running the full suite now. Pushing needs your approval, because `git push` is not in the allowed commands for this project.',
    'The unit tests passed, so the next step is the whole workspace. The push is outside the allowed command list for this project, so I have to ask before running it.',
  );
  c.plan(QUEUE_PLAN('in_progress', 'pending'));
  await c.tool('shell', { command: 'cargo test --workspace' }, output(`   Compiling henia-provider v0.3.0
   Compiling henia-core v0.3.0
    Finished \`test\` profile in 21.40s
     Running unittests src/lib.rs (henia_core)

running 150 tests
test result: ok. 148 passed; 0 failed; 2 ignored; finished in 6.02s

     Running unittests src/lib.rs (henia_provider)

running 37 tests
test sse::tests::parses_split_frames ... ok
test client::tests::retries_on_429 ... ok

test result: ok. 37 passed; 0 failed; 0 ignored; finished in 2.31s`), 2200);
  await c.step();
  c.plan(QUEUE_PLAN('completed', 'in_progress'));
  await c.tool('shell', { command: 'git push -u origin feat/session-queue' }, output(`To github.com:henia-app/henia.git
 * [new branch]      feat/session-queue -> feat/session-queue
branch 'feat/session-queue' set up to track 'origin/feat/session-queue'.`), 1800);
  c.plan(QUEUE_PLAN('completed', 'completed'));
  await c.say('The workspace suite passed. If the push ran, the branch is on `origin`; if you denied it, it stays local.');
  await c.finish();
};

// ---------- Generic answer to any message ----------

const genericReply = (prompt: string): Script => async (c) => {
  const steps = (a: PlanStatus, b: PlanStatus, d: PlanStatus) => plan(['Read the relevant code', a], ['Make the change', b], ['Verify with the tests', d]);
  await c.say('I will look at the relevant code first, then make a small change and verify it.', `The request is: ${prompt}. Before editing anything I should read the code it touches.`);
  await c.tool('update_plan', { items: steps('in_progress', 'pending', 'pending') }, text('Plan updated.'), 300);
  await c.step();
  await c.tool('read_file', { path: 'src/lib.rs' }, text('pub fn handle(input: &str) -> Result<Output, Error> {\n    let parsed = parse(input)?;\n    // TODO: validate before dispatch\n    dispatch(parsed)\n}'), 500);
  await c.tool('grep', { pattern: 'dispatch(', path: 'src/' }, text('src/lib.rs:44:    dispatch(parsed)\nsrc/router.rs:12:pub fn dispatch(req: Parsed) -> Result<Output, Error> {'), 700);
  await c.step();
  c.plan(steps('completed', 'in_progress', 'pending'));
  await c.say('`handle` dispatches without validating. I will add the check in one place:\n\n| Place | Change |\n| --- | --- |\n| `src/lib.rs` | validate before `dispatch` |');
  await c.tool('edit_file', { path: 'src/lib.rs' }, diff('src/lib.rs', `@@ -41,5 +41,6 @@
 pub fn handle(input: &str) -> Result<Output, Error> {
     let parsed = parse(input)?;
-    // TODO: validate before dispatch
+    parsed.validate()?;
+
     dispatch(parsed)`), 600);
  await c.step();
  c.plan(steps('completed', 'completed', 'in_progress'));
  await c.tool('shell', { command: 'cargo test' }, output('   Compiling app v0.1.0\n    Finished `test` profile in 2.10s\n\nrunning 12 tests\ntest result: ok. 12 passed; 0 failed; 0 ignored; finished in 0.08s'), 3000);
  c.plan(steps('completed', 'completed', 'completed'));
  await c.say('Done. The input is validated before dispatch and the tests pass.');
  await c.finish();
};

// ---------- Short scenarios ----------

const errorHistory: Script = async (c) => {
  c.user('The updater fails with 403 behind our corporate proxy. Find out why.');
  c.error('Could not reach the provider: error sending request for url (https://api.venice.ai/api/v1/chat/completions)');
  c.user('Retry');
  c.error('The provider rejected the API key (401). Check the key in provider settings.');
  c.user('Try again, I updated the key');
  c.error('The provider account has no balance left (402). Top up the account and try again.');
  c.user('Use llama-3.3-70b for now');
  await c.say('I will edit the updater config.');
  await c.tool('edit_file', { path: 'src/updater.rs', old: 'let res =' }, text('The arguments are not valid JSON (EOF while parsing a string). Call the tool again with a complete JSON object.'), 200, true);
  await c.finish();
};

const questionHistory: Script = async (c) => {
  c.user('Move the settings store from the JSON file to SQLite. Keep existing user settings.');
  await c.say('I will check how settings are read and written today.');
  await c.tool('read_file', { path: 'crates/core/src/settings/store.rs' }, text('pub struct SettingsStore {\n    path: PathBuf,\n    cache: RwLock<Settings>,\n}'));
  await c.say('Before I write the migration I need one decision from you.\n\n### How should old settings be migrated?\n\n1. **On first start**: read `settings.json`, write the rows, rename the file to `settings.json.bak`.\n2. **Lazily**: keep reading the JSON file until a setting is changed.\n\nOption 1 is simpler and leaves one source of truth. Which one do you want?');
  await c.finish();
};

const auditLive: Script = async (c) => {
  c.user('Audit every unwrap() in the provider client and tell me which ones can panic in production.');
  await c.say('Three files hold almost all unwrap() calls. I will hand each one to a subagent and read the results together.');
  await c.subagents([
    { name: 'client.rs audit', model: 'qwen3-coder', engine: 'Henia agent', steps: ['Reading crates/provider/src/client.rs', 'Tracing the 6 unwrap() calls', 'Checking callers in the agent loop'], summary: '2 of 6 calls can panic on a malformed response.' },
    { name: 'sse.rs audit', model: 'claude-sonnet', engine: 'Claude Code', steps: ['Reading crates/provider/src/sse.rs', 'Running the SSE parser tests', 'Writing the result'], asks: 'python scripts/split_frames.py crates/provider/tests/sse', summary: '1 call can panic on a frame split inside a UTF-8 character.' },
    { name: 'stream.rs audit', model: 'gpt-5-codex', engine: 'Codex', steps: ['Reading crates/provider/src/stream.rs', 'Checking error paths'], summary: 'All 4 calls are guarded by earlier checks.' },
  ]);
  await c.step();
  await c.say('### Result\n\n| File | unwrap() calls | Can panic |\n| --- | --- | --- |\n| `client.rs` | 6 | 2 |\n| `sse.rs` | 3 | 1 |\n| `stream.rs` | 4 | 0 |\n| `auth.rs` | 1 | 1 |\n\nFour calls can panic on malformed provider output.');
  await c.finish();
};

const notesHistory: Script = async (c) => {
  c.user('Draft release notes for 0.3.0 from the merged pull requests.');
  await c.pause('backoff', c.now() + 4 * 60_000, 'Too many requests (429). The provider asked to slow down.', 3);
  await c.say(`## Henia 0.3.0

This release makes long sessions calmer: input is no longer lost, and the context is compacted before it overflows.

### Highlights

1. **Message queue.** Input sent while the agent works is held and delivered after the current step.
2. **Context compaction.** Old tool output is trimmed at 80% of the window.

### Changes by area

| Area | Change | PR |
| --- | --- | --- |
| Runner | Queue input mid-step | 231 |
| Provider | Retry on \`429\` with backoff | 226 |

### Upgrade

\`\`\`bash
cargo install henia --version 0.3.0
\`\`\`

- The wire protocol is *backward compatible*: older clients ignore new events.`);
  await c.finish();
  c.user(`Good draft. Before it goes out, please go over it once more with these points in mind:

- Keep every highlight to one sentence. People skim the list, they do not read it.
- Name the setting next to each change that has one, so nobody has to search for it.
- Check each highlight against the merged pull requests, not against the plan.
- Move the upgrade command to the top. It is the first thing most readers look for.
- Leave out the internal refactoring, it changes nothing for the people who use the app.
- Say plainly what stays compatible and what does not.

When you are done, start a subsession for the check and tell me what it found.`);
  await c.say('I started a subsession that checks the notes against the merged pull requests.');
  await c.finish();
  c.user('All highlights match a merged pull request. PR 226 is listed under the wrong area.', null, { kind: 'child_report', child_session_id: 'demo-11', title: 'Check the notes against the merged PRs', status: 'done' });
  await c.say('The check is back: every highlight matches a merged pull request. PR 226 was listed under the wrong area, I moved it to **Runner**.');
  await c.finish();
};

// ---------- Pictures: generated images, a page and the screen ----------

const IMG_DIR = 'C:\\dev\\henia\\.henia\\images';

/** A picture for the demo, drawn as SVG so the screenshots need no files. */
function picture(w: number, h: number, body: string): string {
  return `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${w} ${h}" width="${w}" height="${h}">${body}</svg>`)}`;
}

const MARKS = [
  ['#2E5E4E', '#E8C46B', 'M380 300h80v424h-80zM564 300h80v424h-80zM380 472h264v80H380z'],
  ['#3B4A6B', '#F2B880', 'M512 280l220 220-220 220-220-220z'],
  ['#5A3E5D', '#9FD3C7', 'M300 360h424v80H300zM300 584h424v80H300zM472 300h80v424h-80z'],
  ['#2F4858', '#F6AE2D', 'M512 300a212 212 0 1 1 0 424 212 212 0 1 1 0-424zm0 120a92 92 0 1 0 0 184 92 92 0 1 0 0-184z'],
];

const IMAGES: GeneratedImage[] = MARKS.map((_, i) => ({ path: `${IMG_DIR}\\queue-mark-${i + 1}.webp`, provider_id: 'venice', model: 'flux-dev', width: 1024, height: 1024, format: 'webp', elapsed_ms: 18_400, cost_usd: 0.04, blurred: i === 3 }));
IMAGES.forEach((im, i) => {
  const [bg, fg, d] = MARKS[i];
  demoImage(im.path, picture(1024, 1024, `<rect width="1024" height="1024" fill="${bg}"/><path d="${d}" fill="${fg}"/>`));
});

const SCREEN = 'C:\\Tools\\Henia\\data\\screen\\demo-12\\shot-1.png';
demoImage(SCREEN, picture(1600, 900, `<rect width="1600" height="900" fill="#1F2A36"/><rect y="860" width="1600" height="40" fill="#111820"/><rect x="200" y="120" width="1200" height="660" rx="12" fill="#F4F1EA"/><rect x="200" y="120" width="1200" height="48" rx="12" fill="#D9D3C7"/><text x="232" y="152" font-family="Segoe UI, sans-serif" font-size="20" fill="#333">Release banner.png - Photos</text><rect x="420" y="230" width="760" height="428" fill="#2E5E4E"/><path d="M700 330h50v228h-50zM850 330h50v228h-50zM700 420h200v50H700z" fill="#E8C46B"/><rect x="1240" y="700" width="120" height="44" rx="8" fill="#2E5E4E"/><text x="1272" y="728" font-family="Segoe UI, sans-serif" font-size="18" fill="#fff">Export</text>`));

const PAGE = 'C:\\Tools\\Henia\\data\\browser\\demo-12\\page-1.png';
const PAGE_SVG = `<rect width="1280" height="800" fill="#FFFFFF"/><rect width="1280" height="64" fill="#24292F"/><text x="32" y="40" font-family="Segoe UI, sans-serif" font-size="20" fill="#fff">henia-app / henia · Releases</text><text x="64" y="140" font-family="Segoe UI, sans-serif" font-size="34" font-weight="600" fill="#1F2328">Henia 0.3.0</text><rect x="64" y="170" width="70" height="28" rx="14" fill="#1A7F37"/><text x="78" y="190" font-family="Segoe UI, sans-serif" font-size="14" fill="#fff">Latest</text><rect x="64" y="230" width="720" height="16" rx="4" fill="#D0D7DE"/><rect x="64" y="262" width="640" height="16" rx="4" fill="#D0D7DE"/><rect x="64" y="294" width="680" height="16" rx="4" fill="#D0D7DE"/><rect x="64" y="360" width="560" height="315" fill="#2E5E4E"/><path d="M300 420h40v190h-40zM420 420h40v190h-40zM300 495h160v40H300z" fill="#E8C46B"/>`;
demoImage(PAGE, picture(1280, 800, PAGE_SVG));

/** The release page as a browser frame, base64 like the frames the core sends. */
export const BROWSER_FRAME = btoa(String.fromCharCode(...new TextEncoder().encode(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1280 800" width="1280" height="800">${PAGE_SVG}</svg>`)));

const bannerHistory: Script = async (c) => {
  c.user('Make a few logo marks for the 0.3.0 release post, then put the one I pick on the release page.');
  await c.sleep(4_000);
  await c.tool('generate_image', { prompt: 'Minimal logo mark for a release post about a message queue. Flat shapes, one colour each, no text, centred on a solid square.', count: 4 }, { kind: 'images', images: IMAGES, request: null }, 18_400);
  await c.say('Four variants are ready. I will use the first one, as you said, and check it on the screen.');
  await c.tool('computer', { action: 'click', x: 1300, y: 722 }, { kind: 'browser', url: 'screen', title: 'Screen', frame_path: SCREEN, width: 1600, height: 900, click: { x: 1300, y: 722 }, text: null }, 1_200);
  await c.tool('browser_navigate', { url: 'https://github.com/henia-app/henia/releases/tag/v0.3.0' }, { kind: 'browser', url: 'https://github.com/henia-app/henia/releases/tag/v0.3.0', title: 'Release Henia 0.3.0', frame_path: PAGE, width: 1280, height: 800, click: null, text: null }, 2_400);
  await c.tool('read_file', { path: '.env' }, { kind: 'file', path: '.env', action: 'read', size: 182, mime: 'text/plain', preview: null, secret: true, diff: null, text: '(secret file, not shown)' }, 300);
  await c.tool('write_file', { path: 'release/banner.md' }, { kind: 'file', path: 'release/banner.md', action: 'created', size: 96, mime: 'text/markdown', preview: '# 0.3.0 banner', secret: false, diff: '--- /dev/null\n+++ b/release/banner.md\n@@ -0,0 +1,3 @@\n+# 0.3.0 banner\n+\n+![banner](queue-mark-1.webp)\n', text: 'Created release/banner.md' }, 400);
  await c.say('The banner is exported and shows on the release page.');
  await c.finish();
};

/** Replies with artifacts: a landing page in two versions and a diagram. */
const ARTIFACT_PAGE = (accent: string, title: string) => `<!doctype html>
<html><head><style>
body{margin:0;font-family:system-ui,sans-serif;background:#F6F3EE;color:#22261F}
header{padding:48px 40px;background:${accent};color:#fff}
h1{margin:0 0 8px;font-size:34px}p{margin:0;opacity:.9}
.grid{display:grid;grid-template-columns:repeat(3,1fr);gap:16px;padding:32px 40px}
.card{background:#fff;border-radius:12px;padding:16px;box-shadow:0 1px 3px rgba(0,0,0,.1)}
button{margin-top:16px;padding:10px 18px;border:0;border-radius:8px;background:#fff;color:${accent};font-weight:600}
</style></head><body>
<header><h1>${title}</h1><p>One window for every coding agent.</p><button onclick="this.textContent='Thanks!'">Get the beta</button></header>
<div class="grid"><div class="card"><b>Sessions</b><p>Run many at once.</p></div><div class="card"><b>Limits</b><p>Waits and resumes.</p></div><div class="card"><b>Remote</b><p>Approve from the phone.</p></div></div>
</body></html>`;
const artifactHistory: Script = async (c) => {
  c.user('Sketch a landing page for the beta and a diagram of the release flow.');
  await c.say('Here is a first version of the page:\n\n```html landing.html\n' + ARTIFACT_PAGE('#8A5A2B', 'Henia beta') + '\n```');
  await c.finish();
  c.user('Make the header green and the title bolder.');
  await c.say('Updated page:\n\n```html landing.html\n' + ARTIFACT_PAGE('#2E5E4E', 'Henia 0.3 beta') + '\n```\n\nAnd the release flow:\n\n```mermaid\nflowchart LR\n  A[Merge to main] --> B{Tests pass?}\n  B -- yes --> C[Tag v0.3.0]\n  B -- no --> A\n  C --> D[Build installers]\n  D --> E[Publish update]\n```');
  await c.finish();
};

/** Vite's banner as a dev server prints it, colors left out. */
const VITE_BANNER = (port: number) => `> henia-beta@0.3.0 dev
> vite --port ${port}

  VITE v6.3.5  ready in 412 ms

  ➜  Local:   http://localhost:${port}/
  ➜  Network: use --host to expose`;

/** The agent started a dev server twice: the first one stopped, the second still runs. */
/** The beta landing page as the agent's app eyes saw it, at a window size and theme. */
const LANDING_DIR = 'C:\\Tools\\Henia\\data\\app\\demo-19';
const landingPath = (w: number, h: number, theme: 'light' | 'dark') => `${LANDING_DIR}\\landing-${w}x${h}-${theme}.png`;
const landingSvg = (w: number, h: number, dark: boolean) => {
  const phone = w < 600;
  const pad = phone ? 20 : 96;
  const [bg, fg, sub, card, line] = dark ? ['#16181A', '#ECEAE4', '#5E6368', '#1F2224', '#2C3033'] : ['#F6F3EE', '#22261F', '#55595E', '#FFFFFF', '#E2DDD4'];
  const cols = phone ? 1 : 3;
  const gap = 20;
  const cw = (w - 2 * pad - gap * (cols - 1)) / cols;
  const cards = Array.from({ length: cols === 1 ? 2 : 3 }, (_, i) => {
    const x = pad + (cols === 1 ? 0 : i * (cw + gap));
    const y = 360 + (cols === 1 ? i * 150 : 0);
    return `<rect x="${x}" y="${y}" width="${cw}" height="130" rx="12" fill="${card}" stroke="${line}"/><rect x="${x + 20}" y="${y + 24}" width="${cw * 0.5}" height="14" rx="4" fill="${fg}" opacity=".8"/><rect x="${x + 20}" y="${y + 56}" width="${cw - 40}" height="10" rx="4" fill="${sub}"/><rect x="${x + 20}" y="${y + 76}" width="${cw * 0.6}" height="10" rx="4" fill="${sub}"/>`;
  }).join('');
  return `<rect width="${w}" height="${h}" fill="${bg}"/><rect width="${w}" height="64" fill="${dark ? '#1C1F21' : '#FFFFFF'}"/><rect y="64" width="${w}" height="1" fill="${line}"/>`
    + `<text x="${pad}" y="40" font-family="Segoe UI, sans-serif" font-size="18" font-weight="600" fill="${fg}">Henia beta</text>`
    + `<circle cx="${w - pad - 72}" cy="32" r="8" fill="none" stroke="${fg}" stroke-width="2"/><text x="${w - pad - 56}" y="39" font-family="Segoe UI, sans-serif" font-size="15" fill="${fg}">Sign in</text>`
    + `<text x="${pad}" y="${phone ? 170 : 180}" font-family="Segoe UI, sans-serif" font-size="${phone ? 30 : 44}" font-weight="700" fill="${fg}">Agents that ship.</text>`
    + `<text x="${pad}" y="232" font-family="Segoe UI, sans-serif" font-size="${phone ? 15 : 18}" fill="${sub}">One desktop for every coding agent you use.</text>`
    + `<rect x="${pad}" y="268" width="180" height="44" rx="10" fill="#C2410C"/><text x="${pad + 34}" y="296" font-family="Segoe UI, sans-serif" font-size="16" font-weight="600" fill="#fff">Get the beta</text>`
    + `<rect x="${pad + 196}" y="268" width="190" height="44" rx="10" fill="none" stroke="${fg}"/><text x="${pad + 222}" y="296" font-family="Segoe UI, sans-serif" font-size="16" fill="${fg}">Read the docs</text><rect x="${pad + 360}" y="260" width="40" height="60" fill="${bg}"/>`
    + cards;
};
const LANDING_VIEWS: [number, number, 'light' | 'dark'][] = [[1440, 900, 'light'], [390, 844, 'dark'], [1920, 1080, 'light'], [1920, 1080, 'dark'], [1100, 720, 'light'], [1100, 720, 'dark']];
for (const [w, h, theme] of LANDING_VIEWS) demoImage(landingPath(w, h, theme), picture(w, h, landingSvg(w, h, theme === 'dark')));

const LANDING_OUTLINE = `banner @0,0 1440x64
  link "Henia beta" a.logo @96,20 104x26
  navigation nav @1180,16 164x32
    link "Sign in" nav > a.signin @1272,22 72x20
main main @0,65 1440x835
  heading1 "Agents that ship." .hero > h1 @96,138 414x58
  text "One desktop for every coding agent you use." .hero > p @96,212 368x26
  link "Get the beta" .cta-row > a.btn-primary @96,268 180x44
  link "Read the docs" .cta-row > a.btn-secondary @292,268 190x44
  heading3 "Every agent" .cards > article:nth-of-type(1) > h3 @116,384 206x20
  heading3 "One feed" .cards > article:nth-of-type(2) > h3 @532,384 206x20
  heading3 "Your keys" .cards > article:nth-of-type(3) > h3 @948,384 206x20`;

const appView = (w: number, h: number, theme: 'light' | 'dark', locale: string | null = null): ToolResult => ({
  kind: 'app_view', url: 'http://localhost:5174/', title: 'Henia beta', frame_path: landingPath(w, h, theme), width: w, height: h, theme, locale, click: null, outline: LANDING_OUTLINE,
});

const UI_CHECK: ToolResult = {
  kind: 'ui_check',
  url: 'http://localhost:5174/',
  shots: ([[1920, 1080, 'light'], [1920, 1080, 'dark'], [1100, 720, 'light'], [1100, 720, 'dark']] as const).map(([width, height, theme]) => ({ frame_path: landingPath(width, height, theme), width, height, theme })),
  findings: [
    {
      rule: 'clipped', severity: 'error', selector: '.cta-row > a.btn-secondary', measure: '30px', shots: [0, 1, 2, 3],
      rects: [0, 1, 2, 3].map(() => ({ x: 292, y: 268, width: 190, height: 44 })),
      reason: '.cta-row > a.btn-secondary is cut by 30px at the edge of .cta-row, which hides its overflow.',
    },
    {
      rule: 'contrast', severity: 'warning', selector: '.hero > p', measure: '3.18:1', shots: [1, 3],
      rects: [{ x: 96, y: 212, width: 368, height: 26 }, { x: 96, y: 212, width: 368, height: 26 }],
      reason: 'Text of .hero > p has a contrast of 3.18:1, below the 4.5:1 of WCAG AA for normal text (18px).',
    },
    {
      rule: 'icon_text', severity: 'warning', selector: 'nav > a.signin > span', measure: '+1.5px', shots: [0, 1, 2, 3],
      rects: [1920, 1920, 1100, 1100].map((w) => ({ x: w - 176, y: 22, width: 80, height: 20 })),
      reason: 'The text of nav > a.signin > span sits 1.5px below the center of its icon (cap height center 33.5px, icon center 32px).',
    },
  ],
};

const devServerHistory: Script = async (c) => {
  c.user('Start the landing page so I can click through it.');
  await c.tool('shell', { command: 'git status --short' }, output(''), 300);
  await c.tool('shell', { command: 'npm run dev' }, output(VITE_BANNER(5173)), 900);
  c.emit({ type: 'LocalApp', pid: 41872, url: 'http://localhost:5173/', running: true });
  await c.say('The dev server is up. Open the card to see the page in the Browser tab.');
  await c.finish();
  c.user('5173 is taken by my other project. Use another port.');
  c.emit({ type: 'LocalApp', pid: 41872, url: 'http://localhost:5173/', running: false });
  await c.tool('shell', { command: 'npm run dev -- --port 5174' }, output(VITE_BANNER(5174)), 900);
  c.emit({ type: 'LocalApp', pid: 43910, url: 'http://localhost:5174/', running: true });
  await c.say('Moved to port 5174. The old server is stopped.');
  await c.finish();
  c.user('Check how it looks on a phone in the dark theme, then check the layout.');
  await c.tool('app_open', { url: 'http://localhost:5174/' }, appView(1440, 900, 'light'), 1_400);
  await c.tool('app_view', { size: 'phone', theme: 'dark' }, appView(390, 844, 'dark'), 700);
  await c.tool('ui_check', {}, UI_CHECK, 3_200);
  await c.say('The "Read the docs" button is cut by 30px in the CTA row at every size, and the subtitle is too pale in the dark theme. The sign-in label also sits 1.5px low next to its icon. I will fix the three next.');
  await c.finish();
};

// ---------- Quality: a visual comparison, the app log and the checks before finishing ----------

const LANDING_AFTER = `${LANDING_DIR}\\run-20261116\\home_1100x720_light.png`;
const LANDING_DIFF = `${LANDING_DIR}\\run-20261116\\home_1100x720_light.diff.png`;
/** The landing page after the fix: the docs button is whole, the cards sit 16px lower. */
const landingAfterSvg = landingSvg(1100, 720, false)
  .replace(/<rect x="456" y="260" width="40" height="60" fill="#F6F3EE"\/>/, '')
  .replace(/y="(360|384|416|436)"/g, (_, y: string) => `y="${Number(y) + 16}"`);
/** The diff image as the core draws it: the page faded, changed pixels red, each area outlined. */
const landingDiffSvg = `<rect width="1100" height="720" fill="#fff"/><g opacity=".28">${landingAfterSvg}</g>`
  + '<rect x="456" y="268" width="30" height="44" fill="#E62846"/><rect x="96" y="360" width="908" height="146" fill="#E62846" opacity=".55"/>'
  + '<rect x="453" y="265" width="36" height="50" fill="none" stroke="#D6148C" stroke-width="2"/><rect x="93" y="357" width="914" height="152" fill="none" stroke="#D6148C" stroke-width="2"/>';
demoImage(LANDING_AFTER, picture(1100, 720, landingAfterSvg));
demoImage(LANDING_DIFF, picture(1100, 720, landingDiffSvg));

const screen = (w: number, h: number, theme: 'light' | 'dark', state: 'same' | 'changed' | 'new') => ({
  key: `home_${w}x${h}_${theme}`,
  target: { name: '/', url: 'http://localhost:5174/', width: w, height: h, theme, locale: null },
  state,
  baseline_path: state === 'new' ? null : landingPath(w, h, theme),
  current_path: state === 'changed' ? LANDING_AFTER : landingPath(w, h, theme),
  diff_path: state === 'changed' ? LANDING_DIFF : null,
  changed_percent: state === 'changed' ? 4.6 : 0,
  regions: state === 'changed'
    ? [
        { rect: { x: 96, y: 360, width: 908, height: 146 }, pixels: 30_412, elements: ['.cards > article:nth-of-type(1)', '.cards > article:nth-of-type(2)', '.cards > article:nth-of-type(3)'] },
        { rect: { x: 456, y: 268, width: 30, height: 44 }, pixels: 1_120, elements: ['.cta-row > a.btn-secondary'] },
      ]
    : [],
  error: null,
});

const VISUAL_BASELINE: ToolResult = {
  kind: 'visual', mode: 'baseline', run_id: '20261116142233-7b1c90de', project: PROJECT, in_repo: false,
  screens: ([[1920, 1080, 'light'], [1920, 1080, 'dark'], [1100, 720, 'light'], [1100, 720, 'dark']] as const).map(([w, h, theme]) => screen(w, h, theme, 'new')),
};

export const VISUAL_COMPARE: ToolResult = {
  kind: 'visual', mode: 'compare', run_id: '20261116152011-3f9a2c41', project: PROJECT, in_repo: false,
  screens: [screen(1100, 720, 'light', 'changed'), screen(1100, 720, 'dark', 'same'), screen(1920, 1080, 'light', 'same'), screen(1920, 1080, 'dark', 'same')],
};

const UI_CHECK_CLEAN: ToolResult = { ...UI_CHECK, findings: UI_CHECK.kind === 'ui_check' ? UI_CHECK.findings.filter((f) => f.severity !== 'error') : [] };

const APP_LOGS: ToolResult = { kind: 'app_logs', url: 'http://localhost:5174', entries: demoLogs(Date.now()), total: 5 };

const LINT_FAIL = `src/landing/Cards.tsx
  14:7  error  'gap' is assigned a value but never used  @typescript-eslint/no-unused-vars

1 problem (1 error, 0 warnings)`;

const qualityHistory: Script = async (c) => {
  c.user('The docs button in the hero is cut off. Fix it and make sure nothing else on the page moved.');
  await c.tool('app_open', { url: 'http://localhost:5174/' }, appView(1100, 720, 'light'), 1_200);
  await c.tool('visual_baseline', { screens: ['/'] }, VISUAL_BASELINE, 2_400);
  await c.tool('edit_file', { path: 'src/landing/Hero.css', old_string: 'overflow: hidden;', new_string: 'flex-wrap: wrap;' }, { kind: 'diff', path: 'src/landing/Hero.css', diff: '@@ -12,7 +12,7 @@\n .cta-row {\n   display: flex;\n-  overflow: hidden;\n+  flex-wrap: wrap;\n   gap: 16px;\n }' }, 300);
  await c.tool('edit_file', { path: 'src/landing/Cards.tsx', old_string: 'margin-top: 0', new_string: 'margin-top: 16' }, { kind: 'diff', path: 'src/landing/Cards.tsx', diff: '@@ -11,6 +11,7 @@\n export function Cards() {\n+  const gap = 16;\n   return (\n     <section className="cards" style={{ marginTop: 16 }}>' }, 300);
  await c.tool('visual_compare', {}, VISUAL_COMPARE, 2_600);
  await c.tool('app_logs', { level: 'all' }, APP_LOGS, 400);
  await c.say('The docs button is whole now. The comparison also shows the cards 16px lower: that comes from the new top margin, and the log has an exception in `Pricing.tsx` and a failing `/api/plans` request I did not cause.');
  c.emit({
    type: 'GateRan',
    gate: {
      id: 'gate-demo-1', attempt: 1, max_attempts: 2, passed: false, gave_up: false, changed: ['src/landing/Cards.tsx', 'src/landing/Hero.css'],
      checks: [
        { kind: 'command', name: 'pnpm run typecheck', ok: true, summary: '', output: null, duration_ms: 4_200, result: null },
        { kind: 'command', name: 'pnpm run lint', ok: false, summary: 'exit:1', output: LINT_FAIL, duration_ms: 3_100, result: null },
        { kind: 'command', name: 'pnpm run test', ok: true, summary: '', output: null, duration_ms: 9_800, result: null },
        { kind: 'ui_check', name: 'ui_check', ok: true, summary: '', output: null, duration_ms: 5_200, result: UI_CHECK_CLEAN },
        { kind: 'visual', name: 'visual_compare', ok: true, summary: 'changed:1', output: null, duration_ms: 6_100, result: VISUAL_COMPARE },
      ],
    },
  });
  await c.tool('edit_file', { path: 'src/landing/Cards.tsx', old_string: '  const gap = 16;\n', new_string: '' }, { kind: 'diff', path: 'src/landing/Cards.tsx', diff: '@@ -11,7 +11,6 @@\n export function Cards() {\n-  const gap = 16;\n   return (' }, 300);
  c.emit({
    type: 'GateRan',
    gate: {
      id: 'gate-demo-2', attempt: 2, max_attempts: 2, passed: true, gave_up: false, changed: ['src/landing/Cards.tsx', 'src/landing/Hero.css'],
      checks: [
        { kind: 'command', name: 'pnpm run typecheck', ok: true, summary: '', output: null, duration_ms: 4_000, result: null },
        { kind: 'command', name: 'pnpm run lint', ok: true, summary: '', output: null, duration_ms: 2_900, result: null },
        { kind: 'command', name: 'pnpm run test', ok: true, summary: '', output: null, duration_ms: 9_400, result: null },
        { kind: 'ui_check', name: 'ui_check', ok: true, summary: '', output: null, duration_ms: 5_200, result: UI_CHECK_CLEAN },
        { kind: 'visual', name: 'visual_compare', ok: true, summary: 'changed:1', output: null, duration_ms: 6_100, result: VISUAL_COMPARE },
      ],
    },
  });
  await c.say('Lint is clean again. All checks are green.');
  c.emit({ type: 'AppLogsUpdated', errors: 2, warnings: 1, url: 'http://localhost:5174' });
  await c.finish(evidencePassed(([[1920, 1080, 'light'], [1920, 1080, 'dark'], [1100, 720, 'light']] as const).map(([width, height, theme]) => ({ path: landingPath(width, height, theme), width, height, theme, stale: false }))));
}

/** Three turns and what backs each: green for older files, only words, and red. */
const evidenceHistory: Script = async (c) => {
  c.user(evidenceOld.request);
  await c.say('Every parser error now carries its line and column.');
  await c.finish(evidenceOld);
  c.user(evidenceNone.request);
  await c.say('The error shows the source line with a caret under the column. All tests pass.');
  await c.finish(evidenceNone);
  c.user(evidenceFailed.request);
  await c.say('Both tools print the new errors. The caret is still two columns off under wide characters.');
  c.emit({
    type: 'GateRan',
    gate: {
      id: 'gate-demo-3', attempt: 2, max_attempts: 2, passed: false, gave_up: true, changed: evidenceFailed.files.map((f) => f.path),
      checks: [{ kind: 'command', name: 'cargo test -p cli -p lsp -p parser', ok: false, summary: 'exit:101', output: WIDE_FAILURE, duration_ms: 64_000, result: null }],
    },
  });
  await c.finish(evidenceFailed);
}

/** A notes app on the Android emulator and a ledger window on Windows, as native eyes saw them. */
const NATIVE_DIR = 'C:\\Tools\\Henia\\data\\app\\demo-23';
const phonePath = (theme: 'light' | 'dark') => `${NATIVE_DIR}\\notes-1080x2400-${theme}.png`;
const phoneSvg = (dark: boolean) => {
  const [bg, bar, fg, sub, line, accent] = dark
    ? ['#121417', '#1B1F23', '#E8E6E1', '#7A7F86', '#262B30', '#8FB8A8']
    : ['#FFFFFF', '#F3F1EC', '#1E2124', '#A3A3A3', '#ECE9E3', '#2E5E4E'];
  const rows = [['Trail markers', 'Ridge path, 4 km, two forks'], ['Water points', 'Spring at the second bridge'], ['Camp list', 'Tent, stove, 3 days of food'], ['Return route', 'Through the valley, 6 km']]
    .map(([title, note], i) => {
      const y = 260 + i * 230;
      return `<text x="63" y="${y + 70}" font-family="Roboto, Segoe UI, sans-serif" font-size="48" font-weight="500" fill="${fg}">${title}</text>`
        + `<text x="63" y="${y + 135}" font-family="Roboto, Segoe UI, sans-serif" font-size="40" fill="${sub}">${note}</text>`
        + `<rect x="0" y="${y + 228}" width="1080" height="2" fill="${line}"/>`;
    })
    .join('');
  return `<rect width="1080" height="2400" fill="${bg}"/><rect width="1080" height="220" fill="${bar}"/>`
    + `<text x="63" y="60" font-family="Roboto, Segoe UI, sans-serif" font-size="36" fill="${fg}">9:41</text>`
    + `<text x="63" y="170" font-family="Roboto, Segoe UI, sans-serif" font-size="62" font-weight="600" fill="${fg}">Field notes</text>`
    + `<circle cx="981" cy="133" r="20" fill="none" stroke="${fg}" stroke-width="6"/><path d="M996 148l18 18" stroke="${fg}" stroke-width="6"/>`
    + rows
    + `<rect x="870" y="2150" width="147" height="147" rx="40" fill="${accent}"/><path d="M943 2195v57M915 2223h57" stroke="${bg}" stroke-width="8"/>`;
};
for (const theme of ['light', 'dark'] as const) demoImage(phonePath(theme), picture(1080, 2400, phoneSvg(theme === 'dark')));

const LEDGER = `${NATIVE_DIR}\\ledger-1100x720-light.png`;
demoImage(LEDGER, picture(1100, 720, `<rect width="1100" height="720" fill="#F7F7F5"/><rect width="1100" height="40" fill="#FFFFFF"/>`
  + `<text x="16" y="26" font-family="Segoe UI, sans-serif" font-size="14" fill="#222">Ledger</text>`
  + `<rect x="0" y="40" width="220" height="680" fill="#EFEDE8"/>`
  + ['Accounts', 'Invoices', 'Reports'].map((label, i) => `<text x="24" y="${84 + i * 40}" font-family="Segoe UI, sans-serif" font-size="15" fill="#333">${label}</text>`).join('')
  + `<text x="252" y="92" font-family="Segoe UI, sans-serif" font-size="24" font-weight="600" fill="#222">Invoices</text>`
  + [['INV-0412', 'Northwind', '1 240,00'], ['INV-0413', 'Contoso', '310,50'], ['INV-0414', 'Fabrikam', '4 015,00']]
    .map(([id, client, sum], i) => `<text x="252" y="${150 + i * 44}" font-family="Segoe UI, sans-serif" font-size="15" fill="#333">${id}</text><text x="420" y="${150 + i * 44}" font-family="Segoe UI, sans-serif" font-size="15" fill="#333">${client}</text><text x="1060" y="${150 + i * 44}" text-anchor="end" font-family="Segoe UI, sans-serif" font-size="15" fill="#333">${sum}</text>`).join('')
  + `<rect x="964" y="64" width="112" height="32" rx="6" fill="#2E5E4E"/><text x="986" y="86" font-family="Segoe UI, sans-serif" font-size="14" fill="#fff">New invoice</text>`));

const PIXEL: AppTarget = { platform: 'android', device: 'Pixel 6', virtual_device: true, os: 'Android 16', app: 'com.example.notes', flutter: false };
const NOTES_OUTLINE = `window @0,0 1080x2400
  toolbar id=com.example.notes:id/toolbar @0,63 1080x157
    text "Field notes" @63,105 420x73
    button "Search" id=com.example.notes:id/search @948,100 66x66
  list [scrolls] id=com.example.notes:id/notes @0,220 1080x2180
    button id=com.example.notes:id/notes > button @0,240 1080x228
      text "Trail markers" @63,286 360x60
      text "Ridge path, 4 km, two forks" id=com.example.notes:id/subtitle @63,350 560x52
    button id=com.example.notes:id/notes > button[2] @0,470 1080x228
      text "Water points" @63,516 330x60
      text "Spring at the second bridge" id=com.example.notes:id/subtitle[2] @63,580 540x52
  button "New note" id=com.example.notes:id/fab @870,2150 147x147`;

const notesView = (theme: 'light' | 'dark', click: { x: number; y: number } | null = null): ToolResult => ({
  kind: 'app_view', url: 'android://com.example.notes/com.example.notes.MainActivity', title: 'MainActivity', frame_path: phonePath(theme), width: 1080, height: 2400, theme, locale: null, click, outline: NOTES_OUTLINE, target: PIXEL,
});

const NOTES_CHECK: ToolResult = {
  kind: 'ui_check',
  url: 'android://com.example.notes/com.example.notes.MainActivity',
  target: PIXEL,
  shots: [{ frame_path: phonePath('light'), width: 1080, height: 2400, theme: 'light' }, { frame_path: phonePath('dark'), width: 1080, height: 2400, theme: 'dark' }],
  findings: [
    {
      rule: 'contrast', severity: 'error', selector: 'id=com.example.notes:id/subtitle', measure: '2.52:1', shots: [0],
      rects: [{ x: 63, y: 350, width: 560, height: 52 }],
      reason: 'Text of id=com.example.notes:id/subtitle has a contrast of 2.52:1 on the shot (#a3a3a3 on #ffffff), below the 4.5:1 of WCAG AA for normal text (about 17.1dp).',
    },
    {
      rule: 'tap_target', severity: 'warning', selector: 'button "Search"', measure: '25.1x25.1dp', shots: [0, 1],
      rects: [{ x: 948, y: 100, width: 66, height: 66 }, { x: 948, y: 100, width: 66, height: 66 }],
      reason: 'button "Search" is 25.1x25.1dp, smaller than the 48dp the platform asks for a touch target.',
    },
    {
      rule: 'contrast', severity: 'warning', selector: 'id=com.example.notes:id/subtitle', measure: '4.12:1', shots: [1],
      rects: [{ x: 63, y: 350, width: 560, height: 52 }],
      reason: 'Text of id=com.example.notes:id/subtitle has a contrast of 4.12:1 on the shot (#7a7f86 on #121417), below the 4.5:1 of WCAG AA for normal text (about 17.1dp).',
    },
  ],
};

const LEDGER_VIEW: ToolResult = {
  kind: 'app_view', url: 'window://Ledger', title: 'Ledger', frame_path: LEDGER, width: 1100, height: 720, theme: 'light', locale: null, click: null, target: { platform: 'windows', device: null, virtual_device: false, os: 'Windows 11', app: 'Ledger', flutter: false },
  outline: `window "Ledger" @0,0 1100x720
  list id=Sections @0,40 220x680
    listitem "Accounts" @0,64 220x36
    listitem "Invoices" [selected] @0,104 220x36
    listitem "Reports" @0,144 220x36
  heading "Invoices" @252,68 120x32
  button "New invoice" id=NewInvoice @964,64 112x32
  table id=InvoiceGrid @252,120 820x160`,
};

const nativeHistory: Script = async (c) => {
  c.user('Run the notes app on the Pixel emulator and check the list screen in both themes.');
  await c.tool('app_open', { package: 'com.example.notes', device: 'Pixel_6' }, notesView('light'), 2_400);
  await c.tool('app_act', { action: 'tap', selector: 'button "Search"' }, notesView('light', { x: 981, y: 133 }), 900);
  await c.tool('app_act', { action: 'back' }, notesView('light'), 500);
  await c.tool('ui_check', { themes: ['light', 'dark'] }, NOTES_CHECK, 2_800);
  await c.say('The note subtitles are too pale: 2.52:1 in the light theme and 4.12:1 in the dark one. The search button is 25dp, below the 48dp touch target. I will raise the subtitle color and give the button a 48dp hit area.');
  await c.finish();
  c.user('Also look at the ledger window on my desktop.');
  await c.tool('app_open', { window: 'Ledger', process: 'Ledger' }, LEDGER_VIEW, 1_200);
  await c.say('The ledger shows the Invoices list with three rows and the New invoice button at the top right. Nothing is cut or covered at 1100x720.');
  await c.finish();
};

/** A hostile artifact for the isolation check of a probe build (VITE_PROBE=1 only). */
const PROBE_PAGE = `<!doctype html><html><body style="font:14px system-ui;padding:16px">
<h3>Isolation probe</h3><pre id="out">running</pre>
<script>
const out = [];
const log = (k, v) => { out.push(k + ': ' + v); document.getElementById('out').textContent = out.join(String.fromCharCode(10)); };
log('origin', String(self.origin));
log('tauri internals', typeof window.__TAURI_INTERNALS__);
try { log('parent document', String(!!parent.document.body)); } catch (e) { log('parent document', 'blocked'); }
try { localStorage.setItem('x', '1'); log('localStorage', 'usable'); } catch (e) { log('localStorage', 'blocked'); }
fetch('https://example.com').then(() => log('fetch internet', 'REACHED'), () => log('fetch internet', 'blocked'));
fetch('http://ipc.localhost/core_endpoint', { method: 'POST' }).then(() => log('fetch ipc', 'REACHED'), () => log('fetch ipc', 'blocked'));
fetch('http://127.0.0.1:1/').then(() => log('fetch localhost', 'REACHED'), () => log('fetch localhost', 'blocked'));
try { const ws = new WebSocket('ws://127.0.0.1:9/'); ws.onerror = () => log('websocket', 'blocked or refused'); } catch (e) { log('websocket', 'blocked'); }
const img = new Image(); img.onload = () => log('image from internet', 'REACHED'); img.onerror = () => log('image from internet', 'blocked'); img.src = 'https://example.com/favicon.ico';
setTimeout(() => { try { window.open('https://example.com'); log('popup', 'tried'); } catch (e) { log('popup', 'blocked'); } }, 300);
setTimeout(() => { log('navigate frame', 'trying'); location.href = 'https://example.com/?leak=1'; }, 2500);
</script></body></html>`;
const probeHistory: Script = async (c) => {
  c.user('Show the isolation probe.');
  await c.say('```html probe.html\n' + PROBE_PAGE + '\n```');
  await c.finish();
};

const shortHistory = (ask: string, answer: string): Script => async (c) => {
  c.user(ask);
  await c.sleep(30_000);
  await c.say(answer);
  await c.finish();
};

/** Calls named by the agent's own CLI, not by Henia. */
const agentHistory: Script = async (c) => {
  c.user('Check every highlight against the merged pull requests.');
  await c.sleep(4_000);
  await c.tool('Bash', { command: 'gh pr list --state merged --limit 40 --json number,title,labels', description: 'List the merged pull requests' }, output('226\tQueue: keep the order after a restart\n231\tSettings: search'), 2400);
  await c.tool('Read', { file_path: 'C:\\dev\\henia\\docs\\releases\\0.3.0.md', offset: 1, limit: 80 }, text('# Henia 0.3.0\n\nQueue, search and quieter tool calls.'), 120);
  await c.tool('Grep', { pattern: 'PR 226', path: 'docs' }, text('docs/releases/0.3.0.md:14: PR 226'), 90);
  await c.tool('Bash', { command: 'npm run check:links -- docs/releases/0.3.0.md', description: 'Check the links of the notes' }, output('1 broken link: #settings-search', 1), 5200);
  await c.tool('Edit', { file_path: 'C:\\dev\\henia\\docs\\releases\\0.3.0.md', old_string: 'x', new_string: 'y' }, { kind: 'diff', path: 'docs/releases/0.3.0.md', diff: '--- a/docs/releases/0.3.0.md\n+++ b/docs/releases/0.3.0.md\n@@ -12,3 +12,4 @@\n ## Highlights\n-- [Search](#settings-search)\n+- [Search](#search)\n+- Queue: keeps the order after a restart (PR 226)\n ' }, 80);
  await c.tool('exec_command', { command: '"C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command "npm run check:links"', cwd: 'C:\\dev\\henia' }, output('0 broken links'), 267_000);
  await c.tool('mcp__github__get_pull_request', { url: 'henia-app/henia#226' }, text('Merged by the owner.'), 900);
  await c.say('All highlights match a merged pull request. PR 226 is listed under the wrong area.');
  await c.finish();
};

/** A long transcript for scroll and render measurements. */
const perfHistory = (count: number): Script => async (c) => {
  for (let i = 0; i < count / 2; i++) {
    c.user(`Message ${i * 2 + 1}: tighten the retry loop in module ${i} and show the code.`);
    await c.say(`Here is the change for module \`m${i}\`, it caps the backoff and keeps the jitter:\n\n\`\`\`rust src/m${i}/retry.rs\npub async fn retry<T>(mut op: impl FnMut() -> Result<T, Error>) -> Result<T, Error> {\n    let mut delay = Duration::from_millis(200);\n    for attempt in 0..5 {\n        match op() {\n            Ok(v) => return Ok(v),\n            Err(e) if attempt == 4 => return Err(e),\n            Err(_) => sleep(delay.min(CAP)).await,\n        }\n        delay *= 2; // attempt ${i}\n    }\n    unreachable!()\n}\n\`\`\`\n\n- capped at \`CAP\`\n- five attempts, then the last error is returned`);
    if (i % 3 === 0) await c.tool('shell', { command: `cargo test -p m${i}` }, output('running 4 tests\ntest result: ok. 4 passed; 0 failed'), 900);
    await c.finish();
  }
};

/** A local model without function calling: it writes its calls as text, Henia shows them as tool blocks. */
const webHistory: Script = async (c) => {
  c.user('Find out how web search works in the Venice API and write it down in docs/search.md.');
  await c.say('I will search first, then read the reference page.');
  await c.tool('web_search', { query: 'Venice API web search augment endpoint', count: 5 }, text(`Results for "Venice API web search augment endpoint" (Venice):

1. Web search - Venice API docs
   https://docs.venice.ai/api-reference/endpoint/augment/search
   Search the web and get back titles, addresses and snippets.

2. Chat completions - Venice API docs
   https://docs.venice.ai/api-reference/endpoint/chat/completions
   venice_parameters.enable_web_search turns search on inside a chat request.

3. Model feature suffix
   https://docs.venice.ai/api-reference/endpoint/chat/model_feature_suffix
   Add :enable_web_search=on to the model name.`), 900);
  await c.tool('web_fetch', { url: 'https://docs.venice.ai/api-reference/endpoint/augment/search' }, text(`# Web search - Venice API docs
https://docs.venice.ai/api-reference/endpoint/augment/search

# Web search

POST /augment/search runs a web search. Body: query (up to 400 characters), limit (1 to 20, 10 by default), search_provider.

Each result has a title, url, content and date.`), 1200);
  await c.tool('read_file', { path: 'docs/README.md' }, text('# Docs\n\n- [Providers](providers.md)\n- [Permissions](permissions.md)\n'));
  c.usage(118_400, 900);
  c.compacted(14, COMPACTED, true, 104_200, 9_800);
  await c.tool('write_file', { path: 'docs/search.md', content: '# Web search\n' }, diff('docs/search.md', '@@ -0,0 +1,6 @@\n+# Web search\n+\n+Henia searches through POST /augment/search on Venice,\n+or through Brave Search or Tavily with a key of your own.\n+\n+Results are titles, addresses and snippets.'));
  await c.say('`docs/search.md` now explains the three search providers and what a result holds.');
  await c.finish();
};

/** The next turn asks to fetch a page: the Internet permission. */
const webLive: Script = async (c) => {
  c.user('Check the chat completions page too and add the enable_web_search option.');
  await c.say('Reading the chat completions reference.');
  await c.tool('web_fetch', { url: 'https://docs.venice.ai/api-reference/endpoint/chat/completions' }, text('# Chat completions\n\nvenice_parameters.enable_web_search: auto, on or off.'), 900);
  await c.say('Added the option to the page.');
  await c.finish();
};

/** A release with secrets: the build waited for, its signing key and upload token by name. */
const releaseHistory: Script = async (c) => {
  c.user('Build the 0.3.1 update and wait for CI before publishing.');
  await c.tool('shell', { command: 'npm run tauri build', background: true, secrets: ['TAURI_SIGNING_PRIVATE_KEY'] }, text('Started in the background as process 18412.'), 300);
  await c.waitFor([{ kind: 'process_exit', process_id: 18412 }], 184_000, 'process 18412 exited with code 0');
  await c.waitFor([{ kind: 'github_run', run_id: '9184420113', repo: null }], 312_000, 'GitHub run 9184420113 finished: success');
  await c.say('The bundles are built and signed, and CI is green. Ready to publish when you say.');
  await c.finish();
};

/** The upload asks before its first use of the token, then the dev server is waited for. */
const releaseLive: Script = async (c) => {
  c.user('Publish it, then start the site preview.');
  await c.say('Uploading the update with the release token.');
  await c.secretTool(['UPDATE_TOKEN'], 'npm run publish -- --token "{{secret:UPDATE_TOKEN}}"', { kind: 'command', output: 'Uploading henia_0.3.1_x64-setup.exe\nAuthorization: Bearer {{secret:UPDATE_TOKEN}}\nPublished 0.3.1', exit_code: 0, timed_out: false, truncated: false });
  await c.tool('shell', { command: 'npm run dev', background: true }, text('Started in the background as process 18630.'), 300);
  await c.waitFor([{ kind: 'port', port: 5173, host: '127.0.0.1', open: true }], 600_000, 'port 5173 is open');
  await c.say('Published, and the preview is on http://localhost:5173.');
  await c.finish();
};

const COMPACTED = `The user asked how web search works in the Venice API, to document it in \`docs/search.md\`.

- Found three pages: the augment search endpoint, chat completions and the model suffix.
- **POST /augment/search**: query (up to 400 characters), limit 1 to 20, results with title, url, content and date.
- In chat requests search is \`venice_parameters.enable_web_search\` (auto, on, off).
- \`docs/README.md\` lists the docs pages; the new page goes next to it.`;

const RATE_LIMIT = 'Rate limit exceeded: 300 requests per 5 hours for this key.';
const NO_BALANCE = 'Insufficient balance (402): the account has no credits left.';

const limitHistory: Script = async (c) => {
  c.user('Port the settings screen to the new store and check every field.');
  await c.say('I will split the screen: one subagent ports the fields, another checks the store tests on Codex.');
  await c.tool('read_file', { path: 'apps/desktop/ui/src/screens/Settings.tsx' }, text('export function Settings() {\n  const store = useLegacyStore();\n  ...\n}'));
};

/** Paused for a limit with two subagents: one waits with it, one runs on another engine. */
const limitLive: Script = async (c) => {
  const until = c.s.info.limit_wait?.until ?? c.now() + 47 * 60_000;
  const { waiting, elsewhere } = c.pausedChildren(
    { name: 'fields port', model: 'qwen3-coder', engine: 'Henia agent', steps: [], summary: 'All 14 fields read from the new store.' },
    { name: 'store tests', model: 'gpt-5-codex', engine: 'Codex', steps: ['Running the store tests'], summary: 'All 31 store tests pass.' },
  );
  await c.pause('reset', until, RATE_LIMIT);
  await c.say('The limit has reset. I am picking up the remaining five fields where I stopped.');
  c.finishChildren(waiting, elsewhere);
  await c.finish();
};

const balanceHistory: Script = async (c) => {
  c.user('Translate the onboarding copy into plain, short English and keep the keys.');
  await c.say('I have rewritten 12 of 20 strings so far.');
};

const balanceLive: Script = async (c) => {
  await c.pause('balance', null, NO_BALANCE);
  await c.say('The balance is back. Continuing with the remaining eight strings.');
  await c.finish();
};

const OFFLINE = 'No connection to the provider: tcp connect error: connection refused (os error 10061)';

const offlineHistory: Script = async (c) => {
  c.user('Rename the store hooks to the use* convention and update the imports.');
  await c.say('Renamed six hooks. The imports in the screens are next.');
};

/** The provider cannot be reached: the new message waits and goes once it is back. */
const offlineLive: Script = async (c) => {
  c.user('Also keep the old names as deprecated re-exports for one release.');
  await c.pause('offline', c.now() + 40_000, OFFLINE, 3);
  await c.say('The connection is back. Adding the deprecated re-exports now.');
  await c.finish();
};

/** A task's run that went on on the next engine of its chain at a limit. */
const chainHistory: Script = async (c) => {
  c.fire('sch-3');
  c.user('Check the dependencies for security updates and write a short report. If Codex hits its limit, use Claude Code, then Venice qwen3-coder.');
  await c.say('Reading the lock files for advisories.');
  c.emit({ type: 'BudgetNotice', notice: { kind: 'limit_near', id: 'bn-codex-5h', engine_label: 'Codex', window: '5h', percent: 92, resets_at: c.now() + 2 * 3_600_000, budget_usd: null, budget_tokens: null, action: 'next_engine' } });
  const at = c.now();
  c.emit({ type: 'TurnPaused', wait: { kind: 'backoff', engine: 'agent:codex', until: null, attempt: 1, message: 'Usage limit reached for this plan.' } });
  await c.sleep(6_000);
  c.emit({ type: 'EngineHandoff', handoff: { reason: 'chain', cause: 'limit', from_engine: 'agent:codex', from_label: 'Codex', to_engine: 'agent:claude-code', to_label: 'Claude Code', package: HANDOFF_PACKAGE, at } });
  c.emit({ type: 'TurnResumed', manual: false });
  await c.tool('shell', { command: 'npm audit --omit=dev' }, output('found 1 moderate severity vulnerability\n  postcss  <8.4.31  line return parsing error'), 900);
  await c.say('One moderate advisory: `postcss` below 8.4.31 in the docs site. A patch is ready on the branch `deps/postcss`.');
  await c.finish();
};

const scheduledHistory: Script = async (c) => {
  c.fire('sch-past');
  c.user('Run the PTY resize test 50 times and report any failure.');
  await c.tool('shell', { command: 'cargo test -p pty resize -- --test-threads 1' }, output('running 50 iterations\ntest result: ok. 50 passed; 0 failed'), 1200);
  await c.say('All 50 runs passed. The resize test is stable now.');
  await c.finish();
};

// ---------- Task scope, hooks and a proposed decision ----------

const scopeHistory: Script = async (c) => {
  c.user('Move the settings validation into its own module. Stay in src/settings.');
  await c.tool('read_file', { path: 'src/settings/mod.rs' }, text(`pub mod store;
pub fn load() -> Settings {
    let raw = store::read();
    validate(&raw);
    raw.into()
}`), 400);
  await c.tool('write_file', { path: 'src/settings/validate.rs', content: `pub fn validate(raw: &Raw) -> Result<(), String> {
    raw.check()
}
` }, diff('src/settings/validate.rs', `@@ -0,0 +1,3 @@
+pub fn validate(raw: &Raw) -> Result<(), String> {
+    raw.check()
+}`), 500);
  c.hook('after_edit', 'cargo fmt', 0, '');
  await c.tool('propose_decision', { text: 'Validation of settings lives in src/settings/validate.rs, never in the store.' }, text('Shown to the user, who decides whether it goes into the project card.'), 300);
  await c.say('The validation now lives in `src/settings/validate.rs`. I proposed it as a decision for the project card.');
  await c.finish();
};

const scopeLive: Script = async (c) => {
  c.user('Also mention the new module in the developer guide.');
  await c.say('The guide is in docs/, which is outside the scope of this task, so I have to ask first.');
  await c.tool('write_file', { path: 'docs/guide/settings.md', content: `## Validation
See src/settings/validate.rs.
` }, diff('docs/guide/settings.md', `@@ -12,0 +13,2 @@
+## Validation
+See src/settings/validate.rs.`), 400);
  c.hook('turn_end', 'cargo test -p settings', 1, `test settings::validate::rejects_empty_name ... FAILED

failures:
    settings::validate::rejects_empty_name

test result: FAILED. 11 passed; 1 failed`);
  await c.say('The guide mentions the module now.');
  await c.finish();
};

/** A task as the core keeps it, with what a demo needs changed. */
export function task(s: Partial<Schedule> & Pick<Schedule, 'id' | 'session_id' | 'prompt' | 'next_run' | 'kind'>): Schedule {
  return {
    every_minutes: s.kind.type === 'every' ? s.kind.minutes : null,
    max_runs: null,
    expires_at: null,
    runs: 0,
    last_run: null,
    created_by: 'user',
    name: '',
    mode: 'continue',
    project_path: PROJECT,
    group_id: null,
    chain: [],
    permission_mode: null,
    paused: false,
    done: false,
    notify: true,
    history: [],
    created_at: s.next_run - 86_400_000,
    ...s,
  };
}

const CODEX = { kind: 'agent', agent_id: 'codex', model: null } as const;
const CLAUDE = { kind: 'agent', agent_id: 'claude-code', model: null } as const;

/** Schedules of the demo sessions, relative to now. */
export function buildSchedules(now: number): Schedule[] {
  const h = 3_600_000;
  return [
    task({
      id: 'sch-1', session_id: 'demo-3', prompt: 'Check the subsessions and report what changed', next_run: now + 72 * 60_000, kind: { type: 'every', minutes: 120 }, expires_at: now + 6 * 86_400_000, runs: 3, last_run: now - 48 * 60_000, created_by: 'agent',
      history: [{ started_at: now - 48 * 60_000, finished_at: now - 44 * 60_000, session_id: 'demo-3', engine_label: 'qwen3-coder', outcome: 'finished', switches: [], events: [], summary: 'Two subsessions finished, one waits for a review.' }],
    }),
    task({ id: 'sch-2', session_id: 'demo-2', prompt: 'Check that the migration test still passes on the CI', next_run: now + 2 * h, kind: { type: 'once' } }),
    task({
      id: 'sch-3', session_id: 'demo-20', name: 'Nightly dependency check', prompt: 'Check the dependencies for security updates and write a short report. If Codex hits its limit, use Claude Code, then Venice qwen3-coder.',
      next_run: now + 9 * h, kind: { type: 'cron', expr: '0 2 * * 1-5' }, runs: 12, last_run: now - 15 * h,
      chain: [CODEX, CLAUDE, { kind: 'henia', provider_id: 'venice', model: 'qwen3-coder' }],
      history: [
        { started_at: now - 39 * h, finished_at: now - 39 * h + 6 * 60_000, session_id: 'demo-20', engine_label: 'Codex', outcome: 'finished', switches: [], events: [], summary: 'No new advisories.' },
        { started_at: now - 15 * h, finished_at: now - 15 * h + 9 * 60_000, session_id: 'demo-20', engine_label: 'Claude Code', outcome: 'finished', switches: [{ from_label: 'Codex', to_label: 'Claude Code', cause: 'limit', at: now - 15 * h + 2 * 60_000 }], events: [], summary: 'One moderate advisory: postcss below 8.4.31 in the docs site. A patch is ready on a branch.' },
      ],
    }),
    task({
      id: 'sch-4', session_id: 'demo-4', name: 'Morning digest of open issues, pull requests and failing builds across all the repositories of the team', prompt: 'Sum up the open issues, pull requests and failing builds.', mode: 'new_session',
      next_run: now + 18 * h, kind: { type: 'cron', expr: '30 8 * * *' }, runs: 5, last_run: now - 6 * h, chain: [CLAUDE, { kind: 'henia', provider_id: 'venice', model: 'deepseek-v3.2' }],
      history: [{ started_at: now - 6 * h, finished_at: now - 6 * h + 4 * 60_000, session_id: 'demo-4', engine_label: 'deepseek-v3.2', outcome: 'error', switches: [{ from_label: 'Claude Code', to_label: 'deepseek-v3.2', cause: 'unavailable', at: now - 6 * h + 30_000 }], events: [], summary: 'The provider account has no balance left (402).' }],
    }),
    task({ id: 'sch-5', session_id: 'demo-16', name: 'Watch the deploy', prompt: 'Check the deploy and fix what breaks.', next_run: now + 25 * 60_000, kind: { type: 'self_paced', min_minutes: 10, max_minutes: 120 }, paused: true, runs: 2, last_run: now - 3 * h }),
    task({
      id: 'sch-6', session_id: 'demo-16', name: 'Fix red checks', prompt: 'Find why the checks failed, fix it and push to the same branch.', mode: 'new_session', next_run: now - 4 * h,
      kind: { type: 'event', on: ['ci_failed', 'review_comment'], branch: null, max_per_hour: 4 }, runs: 3, last_run: now - 40 * 60_000,
      watch: { ready: true, block: null, error: null, waiting: 0, held: ['feat/queue-order'] },
      history: [{
        started_at: now - 40 * 60_000, finished_at: now - 31 * 60_000, session_id: 'demo-16', engine_label: 'Codex', outcome: 'finished', switches: [], summary: 'The snapshot was out of date. Fixed and pushed.',
        events: [
          { source: 'ci_failed', title: '#214 Keep the order of the queue', url: 'https://github.com/acme/shop/pull/214' },
          { source: 'review_comment', title: '#209 Split the settings store', url: 'https://github.com/acme/shop/pull/209#discussion_r1' },
        ],
      }],
    }),
    task({ id: 'sch-7', session_id: 'demo-2', name: 'Review new pull requests', prompt: 'Review the pull request and write what must change.', mode: 'new_session', next_run: now, kind: { type: 'event', on: ['pull_request'], branch: null, max_per_hour: 2 }, watch: { ready: false, block: 'signed_out', error: null, waiting: 0, held: [] } }),
    task({ id: 'sch-8', session_id: 'demo-4', name: 'After the nightly backup', prompt: 'Read the backup log and tell me if something is missing.', next_run: now, kind: { type: 'event', on: ['webhook'], branch: null, max_per_hour: 4 }, watch: { ready: true, block: null, error: null, waiting: 2, held: [] } }),
  ];
}

/** What the scheduled runs of each demo session cost. */
export const SCHEDULE_USAGE: Record<string, UsageGroup[]> = {
  'demo-3': [{ key: 'sch-1', label: 'Check the subsessions and report what changed', totals: totals(6, 58_200, 4_100, 0.214) }],
  'demo-4': [{ key: 'sch-past', label: 'Run the PTY resize test 50 times', totals: totals(2, 21_300, 900, 0.071) }],
};

// ---------- Session list ----------

/** A top-level session run by Henia's own loop. */
const MAIN_BASE = {
  title_by_user: false,
  engine: { kind: 'henia', agent_id: null, agent_name: null, prompt: 'visible_in_henia', options: [], agent_picks_model: false },
  parent_id: null,
  parent_call_id: null,
  kind: 'main',
  depth: 0,
  agent_type: null,
  limit_wait: null,
  auto_continue: null,
  workspace_id: null,
} as const satisfies Pick<SessionInfo, 'title_by_user' | 'engine' | 'parent_id' | 'parent_call_id' | 'kind' | 'depth' | 'agent_type' | 'limit_wait' | 'auto_continue' | 'workspace_id'>;

export const MAIN_SESSION = { ...MAIN_BASE, extra_roots: [] as string[] };


/** Claude Code hit its limit, Codex took the task over, and the review engine read the result. */
const relayHistory: Script = async (c) => {
  c.user('Port the help screen to the new store and keep every link working.');
  await c.say('Reading the old help screen and the store API first.');
  await c.tool('read_file', { path: 'apps/desktop/ui/src/screens/Help.tsx' }, text('export function Help() {\n  const sections = useLegacyHelp();\n  ...\n}'));
  const at = c.now();
  const wait: LimitWait = { kind: 'backoff', engine: 'agent:claude-code', until: null, attempt: 1, message: "You've hit your session limit" };
  c.emit({ type: 'TurnPaused', wait });
  await c.sleep(20_000);
  c.emit({ type: 'EngineHandoff', handoff: { reason: 'limit', from_engine: 'agent:claude-code', from_label: 'Claude Code', to_engine: 'agent:codex', to_label: 'Codex', package: HANDOFF_PACKAGE, at } });
  c.emit({ type: 'TurnResumed', manual: true });
  await c.say('Picking up from the handoff: the five sections already read from `useHelpStore`, so only the links are left.');
  await c.tool('shell', { command: 'npm test -- help' }, output('Test Files  1 passed (1)\n     Tests  9 passed (9)'), 1200);
  await c.say('All nine help tests pass. The old `/help` route now redirects to `/settings/help`.');
  await c.finish();
  c.emit({ type: 'ReviewReady', review: { verdict: 'changes', summary: 'The redirect drops the section anchor.', comments: ['`Help.tsx:41` the redirect builds the path without `location.hash`, so `/help#shortcuts` lands at the top.', 'No test covers the redirect; add one next to `help.test.ts`.'], session_id: 'demo-16-review', engine_label: 'Codex', cost_usd: 0.0091 } });
};

export function buildSessions(perf: number): MockSession[] {
  const now = Date.now();
  const dayStart = new Date(now).setHours(0, 0, 0, 0);
  const today = (minutesAgo: number) => Math.max(now - minutesAgo * 60_000, dayStart + 60_000);
  const daysAgo = (d: number) => now - d * 86_400_000;
  const venice = MODELS_BY_PROVIDER.venice[0];
  const make = (n: number, title: string, state: SessionInfo['state'], updated_at: number, history: Script[], live?: Script, limit_wait: LimitWait | null = null): MockSession => ({
    info: {
      id: `demo-${n}`, title, project_path: PROJECT, state, permission_mode: 'ask', provider_id: 'venice', model: venice.id,
      model_info: venice, context_limit: venice.context_length, context_tokens: 31_200, last_error: state === 'error' ? 'Provider error' : null,
      created_at: updated_at - 600_000, updated_at, ...MAIN_SESSION, limit_wait,
    },
    history,
    live,
    reply: (t) => genericReply(t),
  });

  const list = [
    make(1, 'Add message queue to session runner', 'running', now,
      [queueTurn1, async (c) => c.user('Looks right. Run the whole workspace suite, then push the branch.')], queueTurn2),
    make(2, 'Migrate settings store to SQLite', 'done', today(12), [questionHistory]),
    make(3, 'Audit unwrap() calls in provider client', 'running', now, [], auditLive),
    make(4, 'Fix flaky PTY resize test on Windows', 'done', today(95), [shortHistory('The PTY resize test fails one run in ten on Windows. Fix it.', 'The test raced the resize event against the first read. I now wait for the `Resized` event before asserting the size.'), scheduledHistory]),
    make(9, 'Port the settings screen to the new store', 'waiting_for_limit', now, [limitHistory], limitLive, { kind: 'reset', engine: 'provider:venice', until: now + 47 * 60_000, attempt: 1, message: RATE_LIMIT }),
    make(10, 'Translate the onboarding copy', 'needs_balance', today(30), [balanceHistory], balanceLive, { kind: 'balance', engine: 'provider:venice', until: null, attempt: 1, message: NO_BALANCE }),
    { ...make(14, 'Document Venice web search', 'running', today(1), [webHistory], webLive), reply: (t: string) => genericReply(t) },
    make(13, 'Rename the store hooks', 'waiting_for_limit', today(2), [offlineHistory], offlineLive, { kind: 'offline', engine: 'provider:venice', until: now + 40_000, attempt: 3, message: OFFLINE }),
    make(16, 'Port the help screen to the new store', 'done', today(6), [relayHistory]),
    make(20, 'Nightly dependency check', 'done', today(15 * 60), [chainHistory]),
    { ...make(21, 'Publish the 0.3.1 update', 'running', today(4), [releaseHistory], releaseLive), reply: (t: string) => genericReply(t) },
    make(5, 'Draft release notes for 0.3.0', 'done', today(240), [notesHistory]),
    make(12, 'Make the release banner', 'done', today(180), [bannerHistory]),
    make(18, 'Sketch the beta landing page', 'done', today(200), [artifactHistory]),
    make(19, 'Run the beta landing page locally', 'done', today(205), [devServerHistory]),
    make(22, 'Fix the cut docs button on the landing page', 'done', today(150), [qualityHistory]),
    make(24, 'Name the line and the column in parser errors', 'done', today(260), [evidenceHistory]),
    make(23, 'Check the notes app on the Android emulator', 'done', today(210), [nativeHistory]),
    make(6, 'Updater returns 403 behind proxy', 'error', today(320), [errorHistory]),
    make(7, 'Refactor tool registry into trait objects', 'done', daysAgo(3), [shortHistory('Turn the tool registry enum into trait objects so plugins can add tools.', 'The registry now stores `Box<dyn Tool>` behind a name index.')]),
    { ...make(17, 'Move settings validation into a module', 'running', today(3), [scopeHistory], scopeLive), reply: (t: string) => genericReply(t) },
    make(8, 'Explain the permission model', 'idle', daysAgo(4), [shortHistory('Explain the permission model in two paragraphs.', 'Every tool call is checked against the mode of the session. In **Ask before edits** the agent reads freely and asks before it writes or runs a command outside the allowed list.\n\nIn **Full access** nothing is asked. **Plan only** never writes.')]),
  ];
  if (HARDWARE_DEMO) list.push(make(22, 'Flash the plant waterer to the ESP32', 'done', today(150), [hardwareHistory], new URLSearchParams(globalThis.location?.search ?? '').has('hwask') ? hardwareLive : undefined));
  if (new URLSearchParams(globalThis.location?.search ?? '').has('attention')) list.push(...attentionSessions(make));
  // A subsession of the release notes, run by another engine and model.
  const sub = make(11, 'Check the notes against the merged PRs', 'done', today(230), [agentHistory]);
  sub.info = { ...sub.info, parent_id: 'demo-5', kind: 'subsession', depth: 1, model: 'claude-sonnet', model_info: null, context_limit: 1_000_000, engine: { kind: 'agent', agent_id: 'claude-code', agent_name: 'Claude Code', prompt: 'managed_by_agent', options: [], agent_picks_model: false } };
  list.push(sub);
  // The relay session went on on Codex; the Claude Code limit has reset since.
  const relayed = list.find((x) => x.info.id === 'demo-16')!;
  // Codex reported its context in use but no window size: only the tokens show.
  relayed.info = { ...relayed.info, provider_id: null, model: null, model_info: null, context_limit: null, context_tokens: 43_400, engine: { kind: 'agent', agent_id: 'codex', agent_name: 'Codex', prompt: 'managed_by_agent', options: [{ id: 'model', name: 'Model', description: null, category: 'model', current: 'gpt-6.1-sol', values: [{ value: 'gpt-6.1-sol', name: 'gpt-6.1-sol', description: 'Default' }, { value: 'gpt-6.1-mini', name: 'gpt-6.1-mini', description: 'Faster, cheaper' }] }, { id: 'mode', name: 'Mode', description: null, category: 'mode', current: 'auto', values: [{ value: 'read-only', name: 'Read Only', description: null }, { value: 'auto', name: 'Auto', description: null }, { value: 'full-access', name: 'Full Access', description: null }] }], agent_picks_model: true }, relay: { target: { kind: 'agent', agent_id: 'claude-code', model: null }, label: 'Claude Code', engine: 'agent:claude-code', until: now - 5 * 60_000 } };
  // The web session runs on a local model that writes its tool calls as text.
  const web = list.find((x) => x.info.id === 'demo-14')!;
  const local = MODELS_BY_PROVIDER.ollama[0];
  web.info = { ...web.info, provider_id: 'ollama', model: local.id, model_info: { ...local, supports_tools: false }, context_limit: local.context_length, context_tokens: 9_800 };
  // The main demo works in a second folder too.
  const main = list.find((x) => x.info.id === 'demo-1')!;
  main.info = { ...main.info, extra_roots: ['C:\\dev\\shared-ui'] };
  // The task ran on Codex until its limit, then on Claude Code.
  const nightly = list.find((x) => x.info.id === 'demo-20')!;
  nightly.info = { ...nightly.info, title_by_user: true, provider_id: null, model: null, model_info: null, context_limit: null, engine: { kind: 'agent', agent_id: 'claude-code', agent_name: 'Claude Code', prompt: 'managed_by_agent', options: [], agent_picks_model: false, henia_tools: true } };
  // The release runs with full access: only the first use of a secret asks.
  const release = list.find((x) => x.info.id === 'demo-21')!;
  release.info = { ...release.info, permission_mode: 'full_access' };
  const scoped = list.find((x) => x.info.id === 'demo-17')!;
  scoped.info = { ...scoped.info, scope: { globs: ['src/settings/**'], max_changed_lines: 200, changed_lines: 38 }, style: 'concise' };
  if (import.meta.env.VITE_PROBE) list.unshift(make(15, 'Isolation probe', 'done', now, [probeHistory]));
  if (perf) list.push(make(99, `Long transcript, ${perf} messages`, 'idle', today(1), [perfHistory(perf)]));
  return list;
}

// ---------- Engines, limits and money ----------

/** What the engines report about their limits, as the panel shows it. */
export function limitsPanel(now: number): import('@protocol/LimitsPanel').LimitsPanel {
  const spend = (cost: number, requests: number) => totals(requests, requests * 9_000, requests * 700, cost);
  const window = (name: string, used: number | null, resets: number | null, runsOut: number | null, extra: Partial<import('@protocol/LimitWindow').LimitWindow> = {}) => ({
    name, used_percent: used, remaining: null, limit: null, unit: 'percent', resets_at: resets, runs_out_at: runsOut, ...extra,
  });
  return {
    cache_saved_month_usd: 4.37,
    routed_saved_month_usd: 1.12,
    engines: [
      {
        engine: 'agent:claude-code', label: 'Claude Code', source: 'ACP usage updates', read_at: now - 2 * 60_000, note: null,
        windows: [window('5h', 72, now + 110 * 60_000, now + 62 * 60_000), window('7d', 38, now + 3 * 86_400_000, null), window('7d:Fable', 64, now + 3 * 86_400_000, null)],
        today: spend(0, 14), week: spend(0, 61), month: spend(0, 233),
      },
      {
        engine: 'agent:codex', label: 'Codex', source: '~/.codex/sessions', read_at: now - 9 * 60_000, note: null,
        windows: [window('5h', 18, now + 4 * 3_600_000, null), window('7d', 41, now + 5 * 86_400_000, null)],
        today: spend(0, 6), week: spend(0, 28), month: spend(0, 97),
      },
      {
        engine: 'provider:venice', label: 'Venice', source: 'response headers', read_at: now - 60_000, note: null,
        windows: [window('balance', null, null, now + 2 * 86_400_000 + 5 * 3_600_000, { unit: 'usd', remaining: 12.4 }), window('requests', 4, null, null, { unit: 'requests', remaining: 480, limit: 500 })],
        today: spend(0.84, 31), week: spend(4.92, 170), month: spend(18.3, 640),
      },
      {
        engine: 'provider:aggregator', label: 'Aggregator', source: null, read_at: null, note: 'The provider sends no limits or balance with its answers.',
        windows: [], today: spend(0.21, 4), week: spend(1.4, 22), month: spend(3.9, 71),
      },
    ],
  };
}

export const QUEUE_LANES: import('@protocol/SubagentLane').SubagentLane[] = [
  { key: 'provider:venice#1', allowed: 5, max: 10, running: 5, waiting: ['check the store tests', 'port the help page'], throttled: 1 },
  { key: 'cli#1', allowed: 6, max: 6, running: 1, waiting: [], throttled: 0 },
];

/** The package a CLI agent got when a session moved to it, for the showcase. */
export const HANDOFF_PACKAGE = `# Handoff from Claude Code to Codex

You take over a task another engine was working on in this project. It stopped: Claude Code hit a limit (You've hit your session limit). Continue the same task from where it stopped; do not start over. Check the files before you rely on this summary.

## Goal
Port the help screen to the new store and keep every link working.

## Summary of the conversation
- Read the old help screen and the store API.
- Moved the five sections to \`useHelpStore\`; links still point at the old routes.

## Plan
- [x] Read the old screen
- [~] Move the sections to the store
- [ ] Fix the links

## Changed files
\`\`\`diff
apps/desktop/ui/src/screens/Help.tsx | 48 ++++++------
\`\`\`

## Commands run
- \`npm test -- help\` -> failed: 2 of 9 tests failed

## Open questions
- Should the old /help route redirect or stay?`;

/** Answers of the engines being compared, in order. */
/** Earlier comparisons in the demo project: one with an answer kept, one still open. */
export function compareHistory(): CompareGroup[] {
  const now = Date.now();
  const entry = (session_id: string, label: string, answer: string, cost_usd: number, duration_ms: number): CompareEntry => ({ session_id, label, state: 'done', answer, cost_usd, duration_ms, error: null });
  return [
    {
      id: 'cmp-h1',
      prompt: 'How should the session runner store its events so nothing is lost on a crash?',
      project_path: PROJECT,
      picked: 'demo-2',
      created_at: now - 26 * 3_600_000,
      entries: [
        entry('demo-2', 'Claude Code', COMPARE_ANSWERS[0], 0.0042, 8_400),
        entry('demo-3', 'qwen3-coder', COMPARE_ANSWERS[1], 0.0118, 14_900),
        entry('demo-4', 'deepseek-v3.2', COMPARE_ANSWERS[2], 0.0007, 5_200),
      ],
    },
    {
      id: 'cmp-h2',
      prompt: 'Which of the three retry strategies in limits.rs is the safest for a provider that answers 429 without Retry-After?',
      project_path: PROJECT,
      picked: null,
      created_at: now - 3 * 3_600_000,
      entries: [
        entry('demo-12', 'Codex', 'Back off exponentially from 2 s and cap the wait at 5 minutes; jitter keeps parallel sessions apart.', 0.0031, 11_300),
        entry('demo-14', 'glm-4.6', 'Wait a fixed 60 s: providers without Retry-After usually reset per minute.', 0.0019, 6_800),
      ],
    },
  ];
}

export const COMPARE_ANSWERS = [
  'Use a **write-ahead log** with one writer task. It keeps the order of events, survives a crash with at most the last batch lost, and the readers never block the writer.\n\n- simplest to test\n- one more task to supervise',
  'Go with **SQLite in WAL mode** and batch inserts every 50 ms. You get crash safety and queries for free; the cost is about 1 ms per batch on a laptop SSD.\n\nI would not build a custom log for this size of data.',
  'An append-only JSONL file per session is enough below a few thousand events. Move to SQLite only when you need queries across sessions.',
  'Keep events in memory and snapshot every second. Fast, but up to a second of events can be lost on a crash.',
];

/** Open questions of `ask_owner` for the preview. */
export const DEMO_QUESTIONS: import('@protocol/OwnerQuestion').OwnerQuestion[] = [
  { id: 'q1', call_id: 'ask1', question: 'The export has two date formats. Which one should the report use?', options: ['ISO 8601 (2026-12-11)', 'Local, as in the old report', 'Keep both columns'], wait: false, created_at: Date.now() - 12 * 60_000 },
  { id: 'q2', call_id: 'ask2', question: 'May I remove the old migration folder? Nothing imports it, but it was changed last week.', options: ['Remove it', 'Keep it'], wait: true, created_at: Date.now() - 60_000 },
];
