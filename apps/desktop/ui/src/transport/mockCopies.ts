// Isolated copies and attempts for the mock core: one session with three attempts at a task
// and a subsession in its own copy, so the copies list and the comparison have something to show.
import type { Command, Event, ResponseData } from '../protocol/types';
import type { AttemptGroup } from '@protocol/AttemptGroup';
import type { ApplyOutcome } from '@protocol/ApplyOutcome';
import type { Workspace } from '@protocol/Workspace';
import type { WorkspaceDiff } from '@protocol/WorkspaceDiff';
import type { WorkspaceStatus } from '@protocol/WorkspaceStatus';

const DATA = 'C:\\Users\\you\\AppData\\Roaming\\Henia\\workspaces';
const ORIGIN = 'C:\\dev\\henia';

const PATCH_1 = `diff --git a/crates/henia-core/src/limits.rs b/crates/henia-core/src/limits.rs
--- a/crates/henia-core/src/limits.rs
+++ b/crates/henia-core/src/limits.rs
@@ -41,9 +41,14 @@ pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
     let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
-    value.parse::<u64>().ok().map(Duration::from_secs)
+    if let Ok(seconds) = value.trim().parse::<u64>() {
+        return Some(Duration::from_secs(seconds));
+    }
+    // An HTTP date: the wait is the time until then.
+    let at = httpdate::parse_http_date(value).ok()?;
+    at.duration_since(SystemTime::now()).ok()
 }
diff --git a/crates/henia-core/tests/limits.rs b/crates/henia-core/tests/limits.rs
--- a/crates/henia-core/tests/limits.rs
+++ b/crates/henia-core/tests/limits.rs
@@ -12,3 +12,9 @@ fn waits_for_seconds() {
     assert_eq!(retry_after(&seconds("30")), Some(Duration::from_secs(30)));
 }
+
+#[test]
+fn waits_until_an_http_date() {
+    let wait = retry_after(&date_in(90)).unwrap();
+    assert!(wait <= Duration::from_secs(90));
+}
`;

const PATCH_2 = `diff --git a/crates/henia-core/src/limits.rs b/crates/henia-core/src/limits.rs
--- a/crates/henia-core/src/limits.rs
+++ b/crates/henia-core/src/limits.rs
@@ -41,9 +41,11 @@ pub fn retry_after(headers: &HeaderMap) -> Option<Duration> {
     let value = headers.get(RETRY_AFTER)?.to_str().ok()?;
-    value.parse::<u64>().ok().map(Duration::from_secs)
+    match value.parse::<u64>() {
+        Ok(seconds) => Some(Duration::from_secs(seconds)),
+        Err(_) => Some(Duration::from_secs(60)),
+    }
 }
`;

const PATCH_4 = `diff --git a/crates/henia-core/src/compact.rs b/crates/henia-core/src/compact.rs
--- a/crates/henia-core/src/compact.rs
+++ b/crates/henia-core/src/compact.rs
@@ -88,7 +88,9 @@ pub fn summary_budget(window: u32) -> u32 {
-    window / 8
+    // A tenth of the window, but never less than a short answer needs.
+    (window / 10).max(MIN_SUMMARY_TOKENS)
 }
+
+const MIN_SUMMARY_TOKENS: u32 = 2_048;
diff --git a/crates/henia-core/src/agent.rs b/crates/henia-core/src/agent.rs
--- a/crates/henia-core/src/agent.rs
+++ b/crates/henia-core/src/agent.rs
@@ -1204,6 +1204,7 @@ fn compact_now(&self) -> Result<(), String> {
     let budget = summary_budget(self.context_limit());
+    log::debug!("compacting to {budget} tokens");
     self.compact(budget)
 }
diff --git a/docs/compaction.md b/docs/compaction.md
new file mode 100644
--- /dev/null
+++ b/docs/compaction.md
@@ -0,0 +1,3 @@
+# Compaction
+
+The summary gets a tenth of the context window, at least 2048 tokens.
`;

const CHECK_FAIL = `running 14 tests
test waits_for_seconds ... ok
test waits_until_an_http_date ... FAILED

failures:
---- waits_until_an_http_date stdout ----
assertion failed: wait <= Duration::from_secs(90)
  left: 60s

test result: FAILED. 13 passed; 1 failed`;

function workspace(n: number, over: Partial<Workspace> = {}): Workspace {
  const id = `ws${n}`;
  return {
    id,
    kind: 'git_worktree',
    origin_path: ORIGIN,
    path: `${DATA}\\${id}`,
    branch: `henia/${id}`,
    base_commit: '4276604a1e0c5b0d9a7f3c2e8b6d4f1a0c9e7b5d',
    owner_session_id: 'demo-1',
    session_id: `attempt-${n}`,
    attempt_group_id: 'g1',
    label: `Attempt ${n}`,
    created_at: Date.now() - 22 * 60_000,
    applied_at: null,
    applied_commit: null,
    ...over,
  };
}

function diff(id: string, patch: string, files: WorkspaceDiff['files']): WorkspaceDiff {
  return {
    workspace_id: id,
    files,
    insertions: files.reduce((n, f) => n + (f.insertions ?? 0), 0),
    deletions: files.reduce((n, f) => n + (f.deletions ?? 0), 0),
    patch,
    truncated: false,
  };
}

export class CopiesMock {
  private workspaces = new Map<string, WorkspaceStatus>();
  private groups: AttemptGroup[] = [];
  private orphans: WorkspaceStatus[] = [];
  /** Copies whose build output the demo removed. */
  private cleaned = new Set<string>();
  /** Sessions working in their copy right now: the diff waits for them. */
  readonly working = new Set<string>();

  constructor(private emit: (sessionId: string, event: Event) => void, withOrphans: boolean, busyCopy = false) {
    // The subsession in its own copy still working: its diff is refused until it finishes.
    if (busyCopy) this.working.add('demo-3');
    const add = (w: Workspace, changed: number, unapplied = true) => this.workspaces.set(w.id, { workspace: w, exists: true, unapplied, changed_files: changed, orphan: false });
    add(workspace(1), 2);
    add(workspace(2), 1);
    add(workspace(3), 0);
    add(workspace(4, { label: 'Subsession', session_id: 'demo-3', attempt_group_id: null, branch: 'henia/ws4' }), 3);
    add(workspace(5, { kind: 'copy', label: 'Docs pass', branch: null, origin_path: 'C:\\notes', path: `${DATA}\\ws5`, session_id: 'demo-4', attempt_group_id: null, applied_at: Date.now() - 3_600_000, applied_commit: 'c0ffee' }), 1, false);
    this.groups.push({
      id: 'g1',
      session_id: 'demo-1',
      task: 'Read Retry-After as seconds or as an HTTP date, and wait that long before the next request.',
      check_command: 'cargo test -p henia-core limits',
      delete_others: true,
      applied: null,
      closed: false,
      created_at: Date.now() - 22 * 60_000,
      attempts: [
        {
          workspace_id: 'ws1',
          session_id: 'attempt-1',
          label: 'Attempt 1',
          state: 'done',
          engine: 'claude-opus-4-1',
          report: 'Retry-After is read as seconds first, then as an HTTP date. Added a test for the date form.',
          diff: diff('ws1', PATCH_1, [
            { path: 'crates/henia-core/src/limits.rs', change: 'modified', insertions: 6, deletions: 1 },
            { path: 'crates/henia-core/tests/limits.rs', change: 'modified', insertions: 6, deletions: 0 },
          ]),
          check: { command: 'cargo test -p henia-core limits', passed: true, exit_code: 0, output: 'running 14 tests\n...\ntest result: ok. 14 passed; 0 failed', duration_ms: 48_200 },
          cost_usd: 0.42,
          tokens: 61_400,
        },
        {
          workspace_id: 'ws2',
          session_id: 'attempt-2',
          label: 'Attempt 2',
          state: 'done',
          engine: 'Codex, gpt-5',
          report: 'Falls back to 60 seconds when the value is not a number.',
          diff: diff('ws2', PATCH_2, [{ path: 'crates/henia-core/src/limits.rs', change: 'modified', insertions: 4, deletions: 1 }]),
          check: { command: 'cargo test -p henia-core limits', passed: false, exit_code: 101, output: CHECK_FAIL, duration_ms: 51_900 },
          cost_usd: 0.18,
          tokens: 23_900,
        },
        {
          workspace_id: 'ws3',
          session_id: 'attempt-3',
          label: 'Attempt 3',
          state: 'running',
          engine: 'qwen3-coder-480b',
          report: null,
          diff: null,
          check: null,
          cost_usd: 0.05,
          tokens: 9_800,
        },
      ],
    });
    if (withOrphans) {
      this.orphans = [
        { workspace: workspace(7, { label: 'Attempt 2', session_id: 'gone-1', owner_session_id: 'gone' }), exists: true, unapplied: false, changed_files: 0, orphan: true },
        { workspace: workspace(8, { label: 'Fix the parser', session_id: 'gone-2', owner_session_id: 'gone' }), exists: true, unapplied: true, changed_files: 4, orphan: true },
      ];
    }
  }

  /** The answer, or `null` when the command is not about copies. */
  /** Copies of these sessions holding work not merged. */
  unmergedOf(ids: Set<string>) {
    return [...this.workspaces.values()]
      .filter((w) => w.unapplied && (ids.has(w.workspace.owner_session_id) || (w.workspace.session_id !== null && ids.has(w.workspace.session_id))))
      .map((w) => ({ workspace_id: w.workspace.id, label: w.workspace.label, changed_files: w.changed_files }));
  }

  /** Purged sessions take their copies with them. */
  forget(ids: Set<string>) {
    for (const [id, w] of this.workspaces) {
      if (ids.has(w.workspace.owner_session_id) || (w.workspace.session_id !== null && ids.has(w.workspace.session_id))) this.workspaces.delete(id);
    }
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'ListWorkspaces':
        return { type: 'Workspaces', workspaces: [...this.workspaces.values()].filter((w) => !cmd.session_id || w.workspace.owner_session_id === cmd.session_id) };
      case 'GetWorkspaceDiff': {
        const w = this.workspaces.get(cmd.workspace_id);
        if (!w) throw new Error('There is no such copy.');
        // As the core: reading the diff commits in the copy, not while its session works there.
        const attempt = this.groups.flatMap((g) => g.attempts).find((a) => a.workspace_id === cmd.workspace_id);
        if (attempt?.state === 'running' || (w.workspace.session_id !== null && this.working.has(w.workspace.session_id))) {
          throw new Error(`"${w.workspace.label}" is still working. Try again when it has finished.`);
        }
        if (cmd.workspace_id === 'ws4') {
          return { type: 'WorkspaceDiff', diff: diff('ws4', PATCH_4, [
            { path: 'crates/henia-core/src/compact.rs', change: 'modified', insertions: 4, deletions: 1 },
            { path: 'crates/henia-core/src/agent.rs', change: 'modified', insertions: 1, deletions: 0 },
            { path: 'docs/compaction.md', change: 'added', insertions: 3, deletions: 0 },
          ]) };
        }
        return { type: 'WorkspaceDiff', diff: attempt?.diff ?? diff(cmd.workspace_id, '', []) };
      }
      case 'ApplyWorkspace':
        return { type: 'Applied', outcome: this.apply(cmd.workspace_id, cmd.with_conflicts) };
      case 'DeleteWorkspace': {
        const w = this.workspaces.get(cmd.workspace_id);
        if (w?.unapplied && !cmd.force) throw new Error(`"${w.workspace.label}" holds changes that were not applied.`);
        this.workspaces.delete(cmd.workspace_id);
        this.orphans = this.orphans.filter((o) => o.workspace.id !== cmd.workspace_id);
        this.emit('demo-1', { type: 'WorkspacesChanged' });
        return { type: 'Ok' };
      }
      case 'ListOrphanWorkspaces':
        return { type: 'Workspaces', workspaces: this.orphans };
      case 'GetWorkspaceSizes': {
        // Demo sizes: a large build folder in most copies, as cargo leaves it.
        const all = [...this.workspaces.values(), ...this.orphans];
        return {
          type: 'WorkspaceSizes',
          sizes: all.map((w, i) => {
            const build = this.cleaned.has(w.workspace.id) ? 0 : [11_850_000_000, 6_420_000_000, 0, 2_310_000_000][i % 4];
            return { workspace_id: w.workspace.id, bytes: build + 640_000_000 + i * 37_000_000, build_bytes: build, history_bytes: 210_000_000 + i * 9_000_000 };
          }),
        };
      }
      case 'CleanWorkspaceBuild': {
        const ids = cmd.workspace_id ? [cmd.workspace_id] : [...this.workspaces.keys()];
        const all = [...this.workspaces.values(), ...this.orphans];
        let freed = 0;
        for (const id of ids) {
          const i = all.findIndex((w) => w.workspace.id === id);
          if (i >= 0 && !this.cleaned.has(id)) freed += [11_850_000_000, 6_420_000_000, 0, 2_310_000_000][i % 4];
          this.cleaned.add(id);
        }
        return { type: 'BuildCleaned', freed_bytes: freed, busy: [] };
      }
      case 'CleanOrphanWorkspaces': {
        const deleted = this.orphans.filter((o) => !o.unapplied).map((o) => o.workspace.id);
        const kept = this.orphans.filter((o) => o.unapplied).map((o) => o.workspace.id);
        this.orphans = this.orphans.filter((o) => o.unapplied);
        return { type: 'Cleaned', deleted, kept };
      }
      case 'ListAttempts':
        return { type: 'AttemptGroups', groups: this.groups.filter((g) => g.session_id === cmd.session_id) };
      case 'StartAttempts': {
        const id = `g${this.groups.length + 1}`;
        const group: AttemptGroup = {
          id,
          session_id: cmd.session_id,
          task: cmd.task,
          check_command: cmd.check_command ?? null,
          delete_others: cmd.delete_others,
          applied: null,
          closed: false,
          created_at: Date.now(),
          attempts: Array.from({ length: cmd.count }, (_, i) => ({
            workspace_id: `${id}-ws${i + 1}`,
            session_id: `${id}-s${i + 1}`,
            label: `Attempt ${i + 1}`,
            state: 'running' as const,
            engine: 'claude-opus-4-1',
            report: null,
            diff: null,
            check: null,
            cost_usd: 0,
            tokens: 0,
          })),
        };
        this.groups.push(group);
        for (const a of group.attempts) {
          this.workspaces.set(a.workspace_id, { workspace: workspace(0, { id: a.workspace_id, label: a.label, session_id: a.session_id, owner_session_id: cmd.session_id, attempt_group_id: id, branch: `henia/${a.workspace_id}` }), exists: true, unapplied: false, changed_files: 0, orphan: false });
        }
        this.emit(cmd.session_id, { type: 'WorkspacesChanged' });
        return { type: 'AttemptGroup', group };
      }
      case 'ApplyAttempt': {
        const group = this.groups.find((g) => g.id === cmd.group_id);
        if (!group) throw new Error('There are no such attempts.');
        const outcome = this.apply(cmd.workspace_id, cmd.with_conflicts);
        if (outcome.kind === 'applied') {
          group.applied = cmd.workspace_id;
          if (group.delete_others) for (const a of group.attempts) if (a.workspace_id !== cmd.workspace_id) this.workspaces.delete(a.workspace_id);
          this.emit(group.session_id, { type: 'AttemptsUpdated', group: { ...group } });
          this.emit(group.session_id, { type: 'WorkspacesChanged' });
        }
        return { type: 'Applied', outcome };
      }
      case 'DiscardAttempts': {
        const group = this.groups.find((g) => g.id === cmd.group_id);
        if (!group) throw new Error('There are no such attempts.');
        group.closed = true;
        for (const a of group.attempts) this.workspaces.delete(a.workspace_id);
        this.emit(group.session_id, { type: 'AttemptsUpdated', group: { ...group } });
        this.emit(group.session_id, { type: 'WorkspacesChanged' });
        return { type: 'Ok' };
      }
      default:
        return null;
    }
  }

  /** Attempt 1 merges cleanly; anything else touched `limits.rs` the user also changed. */
  private apply(id: string, withConflicts: boolean): ApplyOutcome {
    const w = this.workspaces.get(id);
    if (!w) throw new Error('There is no such copy.');
    if (id !== 'ws1' && !withConflicts) return { kind: 'conflicts', files: ['crates/henia-core/src/limits.rs'] };
    w.unapplied = false;
    w.workspace.applied_at = Date.now();
    const files = this.groups.flatMap((g) => g.attempts).find((a) => a.workspace_id === id)?.diff?.files.map((f) => f.path) ?? [];
    return { kind: 'applied', files, conflicts: id === 'ws1' ? [] : ['crates/henia-core/src/limits.rs'], skipped: [] };
  }
}
