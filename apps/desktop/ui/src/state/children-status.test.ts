import { expect, it, vi } from 'vitest';
import type { SessionInfo } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { isLive } from './view';

const fixture = vi.hoisted(() => ({ state: { summaries: [] as SessionInfo[], activity: {}, sessions: {}, providers: [] } }));
vi.mock('./store', () => ({ useApp: (select: (state: typeof fixture.state) => unknown) => select(fixture.state) }));
import { useChildren } from './children';

it.each([
  ['running', 'running', true],
  ['waiting_for_user', 'waiting', true],
  ['waiting_for_limit', 'paused', true],
  ['done', 'done', false],
  ['error', 'failed', false],
  ['idle', 'stopped', false],
] as const)('preserves the actual %s state after promotion to a subsession', (state, status, live) => {
  fixture.state.summaries = [{ ...MAIN_SESSION, id: 'child', title: 'Child', project_path: '/project', permission_mode: 'ask',
    provider_id: null, model: null, model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1,
    kind: 'subsession', parent_id: 'parent', parent_call_id: 'delegate', state }];
  const children = useChildren(null, 'delegate');
  expect(children).toHaveLength(1);
  expect(children[0]).toMatchObject({ id: 'child', subsession: true, status });
  expect(children.filter(child => isLive(child.status))).toHaveLength(live ? 1 : 0);
});
