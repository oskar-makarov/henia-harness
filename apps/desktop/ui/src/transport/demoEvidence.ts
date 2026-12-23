// Invented records of what backs the result of a turn, for the showcase and the tests: one
// for every way a card can look.
import type { EvidenceCheck } from '@protocol/EvidenceCheck';
import type { Review } from '@protocol/Review';
import type { TaskEvidence } from '@protocol/TaskEvidence';

const check = (c: Partial<EvidenceCheck> & Pick<EvidenceCheck, 'kind' | 'name'>): EvidenceCheck => ({
  cwd: '', source: 'gate', result: 'passed', exit_code: 0, timed_out: false, count: null, at: 0, duration_ms: 4_000, stale: false, runs: 1, ...c,
});

const record = (e: Partial<TaskEvidence> & Pick<TaskEvidence, 'id' | 'session_id' | 'outcome' | 'request'>): TaskEvidence => ({
  message_id: null, at: Date.now() - 600_000, ended: 'finished', files: [], files_total: e.files?.length ?? 0, checks: [], gaps: [], shots: [],
  engines: [{ name: 'Claude Code', model: 'Opus' }], cost: 0.42, branch: 'fix/docs-button', commit: 'a1b2c3d4e5f60718293a4b5c6d7e8f9012345678', uncommitted: true, state: '5e0c1f7a92bd', changed_since: false, ...e,
});

/** All green, with a look at the screen. */
export const evidencePassed = (shots: TaskEvidence['shots']): TaskEvidence => record({
  id: 'ev-passed', session_id: 'demo-22', outcome: 'passed', shots,
  request: 'The docs button in the hero is cut off. Fix it and make sure nothing else on the page moved.',
  files: [
    { path: 'src/landing/Cards.tsx', status: 'modified', added: 1, removed: 1 },
    { path: 'src/landing/Hero.css', status: 'modified', added: 1, removed: 1 },
  ],
  checks: [
    check({ kind: 'layout', name: '', exit_code: null, duration_ms: 5_200 }),
    check({ kind: 'visual', name: '', exit_code: null, result: 'changed', count: 1, duration_ms: 6_100 }),
    check({ kind: 'types', name: 'pnpm run typecheck', runs: 2 }),
    check({ kind: 'lint', name: 'pnpm run lint', duration_ms: 2_900, runs: 2 }),
    check({ kind: 'test', name: 'pnpm run test', duration_ms: 9_400, runs: 2 }),
  ],
});

/** Green for an earlier state of the files. */
export const evidenceOld: TaskEvidence = record({
  id: 'ev-old', session_id: 'demo-24', outcome: 'passed', changed_since: true, branch: 'parser-errors', cost: 0.18,
  request: 'Parser errors should name the line and the column.',
  files: [{ path: 'crates/parser/src/error.rs', status: 'modified', added: 24, removed: 6 }],
  checks: [check({ kind: 'test', name: 'cargo test -p parser', duration_ms: 21_000 })],
});

/** The agent said it was done; nothing Henia saw says so. */
export const evidenceNone: TaskEvidence = record({
  id: 'ev-none', session_id: 'demo-24', outcome: 'unverified', branch: 'parser-errors', cost: null, engines: [{ name: 'Codex', model: 'GPT-5' }],
  request: 'Show the source line under the error, with a caret.',
  files: [
    { path: 'crates/parser/src/render.rs', status: 'added', added: 88, removed: 0 },
    { path: 'crates/parser/src/error.rs', status: 'modified', added: 9, removed: 2 },
  ],
  gaps: [
    { kind: 'no_exit_code', name: 'cargo test -p parser' },
    { kind: 'exit_hidden', name: 'cargo clippy -p parser | tail -20' },
  ],
});

/** Red, and out of date, and more files than fit. */
export const evidenceFailed: TaskEvidence = record({
  id: 'ev-failed', session_id: 'demo-24', outcome: 'failed', branch: 'parser-errors',
  request: 'Use the new errors in the command line tool and the language server, and add tests for tabs and wide characters.',
  files: ['cli/src/main.rs', 'cli/src/report.rs', 'lsp/src/diagnostics.rs', 'lsp/src/position.rs', 'parser/src/render.rs', 'parser/tests/tabs.rs', 'parser/tests/wide.rs', 'parser/tests/fixtures/wide.txt']
    .map((path, i) => ({ path: `crates/${path}`, status: i > 4 ? 'added' as const : 'modified' as const, added: i === 7 ? null : 12 + i * 7, removed: i === 7 ? null : i > 4 ? 0 : i * 3 })),
  checks: [
    check({ kind: 'lint', name: 'cargo clippy --workspace --all-targets -- -D warnings', source: 'tool', stale: true, duration_ms: 48_000 }),
    check({ kind: 'build', name: 'npm run build', cwd: 'editors/vscode', source: 'agent_log', duration_ms: 7_300 }),
    check({ kind: 'test', name: 'cargo test -p cli -p lsp -p parser', result: 'failed', exit_code: 101, duration_ms: 64_000, runs: 2 }),
  ],
  gaps: [{ kind: 'not_allowed', name: 'npm test' }],
});

export const WIDE_FAILURE = `running 14 tests
test tabs::caret_after_two_tabs ... ok
test wide::caret_under_cjk ... FAILED

---- wide::caret_under_cjk stdout ----
assertion \`left == right\` failed
  left: 7
 right: 9`;

/** What another engine said about the turns above, by evidence: as an answer of the core. */
export const demoReviews = (): Record<string, Review[]> => ({
  'ev-none': [{
    verdict: 'changes', summary: 'The caret is right for plain text, but tabs move it and an empty line breaks it.', comments: ['', '', ''], session_id: 'demo-review-1', engine_label: 'Claude Code', cost_usd: 0.07,
    evidence_id: 'ev-none', at: Date.now() - 420_000, changed_since: false,
    findings: [
      { path: 'crates/parser/src/render.rs', line: 41, text: 'The column counts bytes, so a tab or a wide character moves the caret.' },
      { path: 'crates/parser/src/render.rs', line: 63, text: 'An empty source line makes the slice panic.' },
      { text: 'No test covers an error on the last line without a newline.' },
    ],
  }],
  'ev-old': [{
    verdict: 'approve', summary: 'The new fields are filled in on every path.', comments: [], session_id: 'demo-review-2', engine_label: 'Codex', cost_usd: null,
    evidence_id: 'ev-old', at: Date.now() - 900_000, changed_since: true,
  }],
});

export const DEMO_EVIDENCE = [evidenceFailed, evidenceNone, evidenceOld];
