// The demo's quality tools: the gate settings of the project, its board, the open app's
// log and accepting a visual change, kept in memory like the core keeps them.
import { DEMO_EVIDENCE, demoReviews, evidencePassed } from './demoEvidence';
import type { Command, Event, ResponseData } from '../protocol/types';
import type { AppLogEntry } from '@protocol/AppLogEntry';
import type { BoardView } from '@protocol/BoardView';
import type { Review } from '@protocol/Review';
import type { QualityView } from '@protocol/QualityView';

const MIN = 60_000;

/** What the landing page logged while the agent looked at it. */
export function demoLogs(now: number): AppLogEntry[] {
  const base = { stack: null, url: null, method: null, status: null, duration_ms: null, slow: false, headers: [], count: 1 };
  return [
    { ...base, id: 1, at: now - 6 * MIN, kind: 'console', level: 'warning', text: 'React Router: v7_startTransition will be on by default in the next major version.', source: 'http://localhost:5174/node_modules/.vite/deps/react-router-dom.js:4392:13' },
    {
      ...base, id: 2, at: now - 5 * MIN, kind: 'exception', level: 'error', text: "TypeError: Cannot read properties of undefined (reading 'price')",
      source: 'http://localhost:5174/src/Pricing.tsx:41:27',
      stack: 'at PlanCard (http://localhost:5174/src/Pricing.tsx:41:27)\nat renderWithHooks (http://localhost:5174/node_modules/.vite/deps/react-dom.js:11548:26)\nat mountIndeterminateComponent (http://localhost:5174/node_modules/.vite/deps/react-dom.js:14926:21)',
      count: 2,
    },
    {
      ...base, id: 3, at: now - 5 * MIN, kind: 'network', level: 'error', text: 'HTTP 404', url: 'http://localhost:5174/api/plans?currency=eur', method: 'GET', status: 404, duration_ms: 38,
      headers: [{ name: 'content-length', value: '22' }, { name: 'content-type', value: 'application/json' }, { name: 'x-powered-by', value: 'Express' }],
    },
    { ...base, id: 4, at: now - 4 * MIN, kind: 'network', level: 'error', text: 'CORS: MissingAllowOriginHeader (net::ERR_FAILED)', url: 'https://api.henia.site/v1/waitlist', method: 'POST', duration_ms: 212 },
    { ...base, id: 5, at: now - 3 * MIN, kind: 'network', level: 'warning', text: 'Slow: 2840 ms', url: 'http://localhost:5174/fonts/inter-var.woff2', method: 'GET', status: 200, duration_ms: 2840, slow: true, headers: [{ name: 'cache-control', value: 'no-cache' }, { name: 'content-type', value: 'font/woff2' }] },
  ];
}

export function demoBoard(project: string, now: number): BoardView {
  return {
    project,
    claims: [
      { id: 'cl-1', session_id: 'demo-17', session_title: 'Move settings validation into a module', paths: ['src/settings/**', 'src/settings.test.ts'], note: 'splitting validate() by section', at: now - 14 * MIN },
      { id: 'cl-2', session_id: 'demo-1', session_title: 'Add message queue to session runner', paths: ['crates/core/src/session/queue.rs'], note: null, at: now - 3 * MIN },
    ],
    posts: [
      { id: 'bp-1', session_id: 'demo-7', session_title: 'Refactor tool registry into trait objects', kind: 'done', text: 'The registry stores Box<dyn Tool> behind a name index. Plugins register with Registry::register.', paths: ['crates/core/src/tools/mod.rs'], at: now - 3 * 60 * MIN },
      { id: 'bp-2', session_id: 'demo-4', session_title: 'Fix flaky PTY resize test on Windows', kind: 'note', text: 'Do not touch the resize debounce in pty.rs: the Windows test depends on its 50 ms window.', paths: ['crates/core/src/pty.rs'], at: now - 95 * MIN },
      { id: 'bp-3', session_id: '', session_title: '', kind: 'system', text: 'The claim of "Translate the onboarding copy" on src/onboarding/** expired with its turn.', paths: ['src/onboarding/**'], at: now - 40 * MIN },
      { id: 'bp-4', session_id: 'demo-17', session_title: 'Move settings validation into a module', kind: 'handover', text: 'validate() is split; the network section still calls the old helper. Whoever touches network settings next: switch it to validateNetwork().', paths: ['src/settings/network.ts'], at: now - 6 * MIN },
    ],
  };
}

export class QualityMock {
  private views = new Map<string, QualityView>();
  private boards = new Map<string, BoardView>();
  private logs: AppLogEntry[] = demoLogs(Date.now());
  private reviews = demoReviews();

  constructor(private emit: (sessionId: string, event: Event) => void) {}

  private view(project: string): QualityView {
    let v = this.views.get(project);
    if (!v) {
      v = {
        settings: { gate: true, max_attempts: 2, commands: true, ui: true, visual: true, timeout_secs: 600, baselines_in_repo: false },
        commands: [
          { name: 'cargo test', command: 'cargo test', cwd: '', source: 'detected' },
          { name: 'pnpm typecheck', command: 'pnpm run typecheck', cwd: 'apps/desktop/ui', source: 'detected' },
          { name: 'pnpm lint', command: 'pnpm run lint', cwd: 'apps/desktop/ui', source: 'detected' },
          { name: 'pnpm test', command: 'pnpm run test', cwd: 'apps/desktop/ui', source: 'detected' },
        ],
        file_path: `${project}\\.henia\\verify.json`,
        file_hash: null,
        file_error: null,
        trusted: false,
        baselines: 6,
      };
      this.views.set(project, v);
    }
    return v;
  }

  private board(project: string): BoardView {
    let b = this.boards.get(project);
    if (!b) {
      b = demoBoard(project, Date.now());
      this.boards.set(project, b);
    }
    return b;
  }

  /** `second_opinion`: runs for a moment, then finds one thing. */
  review(sessionId: string, evidenceId: string, engine_label: string) {
    const before = this.reviews[evidenceId] ?? [];
    if (before.some((r) => r.running)) throw new Error('This change is being reviewed already.');
    const base: Review = { verdict: 'unclear', summary: '', comments: [], session_id: `review-${before.length}-${evidenceId}`, engine_label, cost_usd: null, evidence_id: evidenceId };
    this.reviews[evidenceId] = [{ ...base, running: true }, ...before];
    setTimeout(() => {
      const review: Review = {
        ...base, at: Date.now(), verdict: 'changes', summary: 'The button is no longer cut off. One width was missed.', cost_usd: 0.03,
        comments: ['src/landing/Hero.css:18 below 360 px the label still wraps'], findings: [{ path: 'src/landing/Hero.css', line: 18, text: 'Below 360 px the label still wraps to a second line.' }],
      };
      this.reviews[evidenceId] = [{ ...review, changed_since: false }, ...before];
      this.emit(sessionId, { type: 'ReviewReady', review });
    }, 2500);
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'GetQuality':
        return { type: 'Quality', quality: this.view(cmd.project_path), ...(cmd.session_id && { evidence: [...DEMO_EVIDENCE, evidencePassed([])].filter((e) => e.session_id === cmd.session_id).map((e) => ({ ...e, reviews: this.reviews[e.id] })) }) };
      case 'SaveQuality': {
        const v = { ...this.view(cmd.project_path), settings: { ...cmd.settings, max_attempts: Math.min(5, Math.max(1, cmd.settings.max_attempts)) } };
        this.views.set(cmd.project_path, v);
        return { type: 'Quality', quality: v };
      }
      case 'TrustVerifyFile': {
        const v = { ...this.view(cmd.project_path), trusted: cmd.trusted };
        this.views.set(cmd.project_path, v);
        return { type: 'Quality', quality: v };
      }
      case 'AcceptVisual':
        return { type: 'VisualAccepted', keys: cmd.keys.length ? cmd.keys : ['home_1100x720_light'] };
      case 'GetAppLogs':
        if (cmd.mark_seen) this.emit(cmd.session_id, { type: 'AppLogsUpdated', errors: 0, warnings: 0, url: 'http://localhost:5174' });
        return { type: 'AppLogs', entries: this.logs, url: 'http://localhost:5174' };
      case 'GetBoard':
        return { type: 'Board', board: this.board(cmd.project_path) };
      case 'ReleaseBoardClaim': {
        const b = this.board(cmd.project_path);
        const claim = b.claims.find((c) => c.id === cmd.claim_id);
        const next: BoardView = {
          ...b,
          claims: b.claims.filter((c) => c.id !== cmd.claim_id),
          posts: claim ? [...b.posts, { id: `bp-${Date.now()}`, session_id: '', session_title: '', kind: 'system', text: `The user released the claim of "${claim.session_title}" on ${claim.paths.join(', ')}.`, paths: claim.paths, at: Date.now() }] : b.posts,
        };
        this.boards.set(cmd.project_path, next);
        this.emit('', { type: 'BoardUpdated', board: next });
        return { type: 'Board', board: next };
      }
      default:
        return null;
    }
  }
}
