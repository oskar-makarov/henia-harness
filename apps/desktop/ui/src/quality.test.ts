// The quality tools in the interface: the gate's line and the log badge in the feed state,
// how the new tools are named, the demo board and accepting a visual change.
import { describe, expect, it } from 'vitest';
import type { Event, SessionInfo } from './protocol/types';
import type { GateRun } from '@protocol/GateRun';
import { describeCall } from './protocol/tools';
import { emptySession, reduce } from './state/reducer';
import { MAIN_SESSION } from './transport/scenarios';
import { QualityMock } from './transport/mockQuality';

const info: SessionInfo = {
  id: 's', title: 'T', project_path: '/p', state: 'idle', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};

const gate = (id: string, passed: boolean): GateRun => ({
  id, attempt: 1, max_attempts: 2, passed, gave_up: false, changed: ['src/a.ts'],
  checks: [{ kind: 'command', name: 'npm test', ok: passed, summary: passed ? '' : 'exit:1', output: passed ? null : 'failed', duration_ms: 10, result: null }],
});

describe('the feed', () => {
  it('shows each run of the gate once, as one line', () => {
    const ran: Event = { type: 'GateRan', gate: gate('g1', false) };
    let state = reduce(emptySession(info), ran, 10);
    state = reduce(state, ran, 11);
    state = reduce(state, { type: 'GateRan', gate: gate('g2', true) }, 12);
    const lines = state.items.filter((i) => i.type === 'gate');
    expect(lines.map((i) => (i.type === 'gate' ? [i.gate.id, i.gate.passed] : null))).toEqual([['g1', false], ['g2', true]]);
  });

  it('keeps the badge of the open app until it is looked at', () => {
    let state = reduce(emptySession(info), { type: 'AppLogsUpdated', errors: 2, warnings: 1, url: 'http://localhost:5173' }, 1);
    expect(state.appLogs).toEqual({ errors: 2, warnings: 1, url: 'http://localhost:5173' });
    state = reduce(state, { type: 'AppLogsUpdated', errors: 0, warnings: 0, url: 'http://localhost:5173' }, 2);
    expect(state.appLogs).toBeNull();
  });
});

describe('tool names', () => {
  it('give the new tools a label and a title', () => {
    expect(describeCall('visual_compare', '{"screens":["/","/settings"]}')).toMatchObject({ view: 'check', labelKey: 'tool.kind.visualCompare', title: '/, /settings' });
    expect(describeCall('app_logs', '{"level":"error","kind":"all","url":"/api"}')).toMatchObject({ view: 'app', title: 'error /api' });
    expect(describeCall('board_claim', '{"paths":["src/a.ts"]}')).toMatchObject({ labelKey: 'tool.kind.boardClaim', title: 'src/a.ts' });
    expect(describeCall('board_post', '{"text":"Done with the parser"}').title).toBe('Done with the parser');
  });
});

describe('the demo', () => {
  it('releases a claim with a line on the board and accepts a change', () => {
    const events: [string, Event][] = [];
    const mock = new QualityMock((sid, e) => events.push([sid, e]));
    const first = mock.handle({ type: 'GetBoard', project_path: '/p' });
    if (first?.type !== 'Board') throw new Error('expected the board');
    const claim = first.board.claims[0];
    const after = mock.handle({ type: 'ReleaseBoardClaim', project_path: '/p', claim_id: claim.id });
    if (after?.type !== 'Board') throw new Error('expected the board');
    expect(after.board.claims.map((c) => c.id)).not.toContain(claim.id);
    expect(after.board.posts.at(-1)?.kind).toBe('system');
    expect(events[0][1].type).toBe('BoardUpdated');
    expect(mock.handle({ type: 'AcceptVisual', project_path: '/p', run_id: 'r', keys: ['home_1100x720_light'] })).toEqual({ type: 'VisualAccepted', keys: ['home_1100x720_light'] });
  });
});
