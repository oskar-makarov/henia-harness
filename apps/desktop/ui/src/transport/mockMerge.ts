// The merge queue and the agent's budget for the mock core: demo-1's queue has a branch in
// every state, a conflict among them, and every session has a budget report built the way
// the core builds it.
import type { Command, Event, ResponseData } from '../protocol/types';
import type { BudgetPolicy } from '@protocol/BudgetPolicy';
import type { BudgetReport } from '@protocol/BudgetReport';
import type { MergeItem } from '@protocol/MergeItem';

const DATA = 'C:\\Users\\you\\AppData\\Roaming\\Henia\\workspaces';
const REPO = 'C:\\dev\\henia';
const MIN = 60_000;

const VERIFY_FAIL = `running 212 tests
test schedule::tests::a_missed_run_runs_once ... ok
test tray::tests::the_menu_lists_running_sessions ... FAILED

failures:
---- tray::tests::the_menu_lists_running_sessions stdout ----
assertion failed: menu.items.len() == 3
  left: 2
 right: 3

test result: FAILED. 211 passed; 1 failed`;

function item(n: number, over: Partial<MergeItem>): MergeItem {
  return {
    id: `mq${n}`,
    workspace_id: `ws${n}`,
    session_id: `copy-${n}`,
    owner_session_id: 'demo-1',
    label: `Copy ${n}`,
    branch: `henia/ws${n}`,
    repo: REPO,
    target: 'main',
    state: 'waiting',
    queued_by: 'user',
    queued_at: Date.now() - (30 - n) * MIN,
    finished_at: null,
    conflicts: [],
    regenerated: [],
    resolver: null,
    verify: null,
    error: null,
    commit: null,
    log: [],
    ...over,
  };
}

function demoQueue(): MergeItem[] {
  const now = Date.now();
  return [
    item(4, {
      label: 'Subsession',
      state: 'merged',
      queued_by: 'auto',
      finished_at: now - 18 * MIN,
      regenerated: ['apps/desktop/ui/package-lock.json'],
      verify: { command: 'cargo test --workspace', passed: true, exit_code: 0, output: 'test result: ok. 212 passed; 0 failed', duration_ms: 94_000 },
      commit: '8f3c2a1d9e7b6c5a4f3e2d1c0b9a8f7e6d5c4b3a',
      log: [
        'Merging henia/ws4 into main.',
        'Conflicts only in generated files: apps/desktop/ui/package-lock.json.',
        'Ran `npm install --package-lock-only --ignore-scripts --no-audit --no-fund`: passed in 6 s',
        'Verify `cargo test --workspace`: passed in 94 s',
        'Merged as 8f3c2a1d9 into main. C:\\dev\\henia is up to date.',
      ],
    }),
    item(6, {
      label: 'Queue limits',
      state: 'conflict',
      queued_by: 'agent',
      conflicts: ['crates/core/src/session/queue.rs'],
      log: ['Merging henia/ws6 into main.', 'Conflicts in source files: crates/core/src/session/queue.rs'],
    }),
    item(7, {
      label: 'Tray menu',
      state: 'failed',
      finished_at: now - 6 * MIN,
      verify: { command: 'cargo test --workspace', passed: false, exit_code: 101, output: VERIFY_FAIL, duration_ms: 88_000 },
      error: 'The verify command `cargo test --workspace` failed.',
      log: ['Merging henia/ws7 into main.', 'The branches merge without conflicts.', 'Verify `cargo test --workspace`: failed with exit code 101 after 88 s', 'Stopped: The verify command `cargo test --workspace` failed.'],
    }),
    item(8, {
      label: 'Limits panel',
      state: 'verifying',
      queued_by: 'auto',
      log: ['Merging henia/ws8 into main.', 'The branches merge without conflicts.'],
    }),
    item(9, { label: 'Docs for the relay', state: 'waiting' }),
  ];
}

/** The copy's queue.rs as the merge left it, conflict markers and all. */
export const CONFLICTED: Record<string, string> = {
  'crates/core/src/session/queue.rs':
    '//! Input that arrives while a step runs waits here.\nuse std::collections::VecDeque;\n\npub struct InputQueue {\n    items: VecDeque<String>,\n<<<<<<< main\n    cap: usize,\n=======\n    cap: usize,\n    dropped: u32,\n>>>>>>> henia/ws6\n}\n\nimpl InputQueue {\n    pub fn new(cap: usize) -> Self {\n<<<<<<< main\n        Self { items: VecDeque::new(), cap }\n=======\n        Self { items: VecDeque::with_capacity(cap), cap, dropped: 0 }\n>>>>>>> henia/ws6\n    }\n}\n',
};

export class MergeMock {
  private queue: MergeItem[] = demoQueue();
  private auto = new Set<string>(['demo-1']);
  private policies = new Map<string, BudgetPolicy>();
  private global: BudgetPolicy = { max_usd: null, max_tokens: null, near_percent: 80, near_limit: 'notify' };

  constructor(private emit: (sessionId: string, event: Event) => void) {
    this.policies.set('demo-1', { max_usd: 10, max_tokens: null, near_percent: 80, near_limit: 'next_engine' });
  }

  private update(id: string, change: (i: MergeItem) => void): MergeItem {
    const found = this.queue.find((i) => i.id === id);
    if (!found) throw new Error('There is no such item in the merge queue.');
    change(found);
    const copy = { ...found, log: [...found.log], conflicts: [...found.conflicts] };
    this.emit(found.owner_session_id, { type: 'MergeUpdated', item: copy });
    return copy;
  }

  /** A retried item goes through the states the core shows, then merges. */
  private run(id: string) {
    setTimeout(() => this.update(id, (i) => { i.state = 'merging'; i.log.push(`Merging ${i.branch} into ${i.target}.`); }), 600);
    setTimeout(() => this.update(id, (i) => { i.state = 'verifying'; i.log.push('The branches merge without conflicts.'); }), 1400);
    setTimeout(() => this.update(id, (i) => {
      i.state = 'merged';
      i.verify = { command: 'cargo test --workspace', passed: true, exit_code: 0, output: 'test result: ok. 212 passed; 0 failed', duration_ms: 91_000 };
      i.commit = '1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e';
      i.finished_at = Date.now();
      i.error = null;
      i.conflicts = [];
      i.log.push('Verify `cargo test --workspace`: passed in 91 s', `Merged as 1b2c3d4e5 into ${i.target}.`);
    }), 2600);
  }

  private policy(sessionId: string | null | undefined): { policy: BudgetPolicy; own: boolean } {
    const own = sessionId ? this.policies.get(sessionId) : undefined;
    return own ? { policy: own, own: true } : { policy: this.global, own: false };
  }

  private report(sessionId: string): BudgetReport {
    const now = Date.now();
    const { policy } = this.policy(sessionId);
    const reset = now + 100 * MIN;
    const spent = 8.62;
    const line =
      'Budget: Now on Claude Code: 5h window 80% used, resets ' + clock(reset) + ', at this pace runs out ' + clock(now + 70 * MIN) +
      '; 7d window 40% used. Fallback chain: Codex: 5h window 20% used | Venice qwen3-coder: balance 12.00 USD. ' +
      `This session spent ${(Math.floor(spent / 0.5) * 0.5).toFixed(2)} USD of its ${policy.max_usd != null ? policy.max_usd.toFixed(2) : '10.00'} USD budget. ` +
      'A limit is near: the session moves to the next engine of its chain. Call `my_budget` for details.';
    return {
      session_id: sessionId,
      engines: [
        {
          engine: 'agent:claude-code',
          label: 'Claude Code',
          current: true,
          windows: [
            { name: '5h', used_percent: 82, remaining: null, limit: null, unit: 'percent', resets_at: reset, runs_out_at: now + 70 * MIN },
            { name: '7d', used_percent: 41, remaining: null, limit: null, unit: 'percent', resets_at: now + 3 * 24 * 60 * MIN, runs_out_at: null },
          ],
          month_usd: 0,
          month_unknown: true,
          out_until: null,
        },
        {
          engine: 'agent:codex',
          label: 'Codex',
          current: false,
          windows: [{ name: '5h', used_percent: 23, remaining: null, limit: null, unit: 'percent', resets_at: now + 210 * MIN, runs_out_at: null }],
          month_usd: 0,
          month_unknown: true,
          out_until: null,
        },
        {
          engine: 'provider:venice',
          label: 'Venice qwen3-coder',
          current: false,
          windows: [{ name: 'balance', used_percent: null, remaining: 12.4, limit: null, unit: 'usd', resets_at: null, runs_out_at: now + 9 * 24 * 60 * MIN }],
          month_usd: 4.18,
          month_unknown: false,
          out_until: null,
        },
      ],
      spent_usd: spent,
      spent_unknown: true,
      tokens: 412_300,
      policy,
      near: true,
      over: policy.max_usd != null && spent >= policy.max_usd,
      line,
    };
  }

  /** The answer, or `null` when the command is not about the merge queue or budgets. */
  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'ListMergeQueue':
        return { type: 'MergeQueue', items: this.queue.filter((i) => !cmd.session_id || i.owner_session_id === cmd.session_id).map((i) => ({ ...i })), auto: !!cmd.session_id && this.auto.has(cmd.session_id) };
      case 'QueueMerge': {
        const existing = this.queue.find((i) => i.workspace_id === cmd.workspace_id);
        if (existing) {
          const next = this.update(existing.id, (i) => { i.state = 'waiting'; i.error = null; i.log = []; });
          this.run(existing.id);
          return { type: 'MergeItem', item: next };
        }
        const n = 20 + this.queue.length;
        const fresh = item(n, { id: `mq${n}`, workspace_id: cmd.workspace_id, label: cmd.workspace_id === 'ws4' ? 'Subsession' : `Copy ${n}`, branch: `henia/${cmd.workspace_id}`, target: cmd.target ?? 'main', queued_at: Date.now() });
        this.queue.push(fresh);
        this.emit(fresh.owner_session_id, { type: 'MergeUpdated', item: { ...fresh } });
        this.run(fresh.id);
        return { type: 'MergeItem', item: { ...fresh } };
      }
      case 'RetryMerge': {
        const next = this.update(cmd.item_id, (i) => { i.state = 'waiting'; i.error = null; i.verify = null; i.finished_at = null; });
        this.run(cmd.item_id);
        return { type: 'MergeItem', item: next };
      }
      case 'RemoveMerge': {
        const found = this.queue.find((i) => i.id === cmd.item_id);
        if (found && (found.state === 'merging' || found.state === 'verifying')) throw new Error('This branch is being merged. Remove it when it is done.');
        this.queue = this.queue.filter((i) => i.id !== cmd.item_id);
        return { type: 'Ok' };
      }
      case 'ResolveMerge': {
        const found = this.update(cmd.item_id, (i) => { i.resolver = cmd.resolver; });
        return { type: 'MergeFiles', root: cmd.resolver === 'user' ? `${DATA}\\${found.workspace_id}` : '', files: found.conflicts };
      }
      case 'SetAutoMerge':
        if (cmd.enabled) this.auto.add(cmd.session_id);
        else this.auto.delete(cmd.session_id);
        return { type: 'Ok' };
      case 'GetBudget':
        return { type: 'Budget', report: this.report(cmd.session_id) };
      case 'GetBudgetPolicy':
        return { type: 'BudgetPolicy', ...this.policy(cmd.session_id) };
      case 'SetBudgetPolicy':
        if (cmd.session_id) {
          if (cmd.policy) this.policies.set(cmd.session_id, cmd.policy);
          else this.policies.delete(cmd.session_id);
        } else {
          this.global = cmd.policy ?? { max_usd: null, max_tokens: null, near_percent: 80, near_limit: 'notify' };
        }
        return { type: 'BudgetPolicy', ...this.policy(cmd.session_id) };
      default:
        return null;
    }
  }
}

function clock(at: number): string {
  const d = new Date(at - (at % (15 * MIN)));
  return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
}
