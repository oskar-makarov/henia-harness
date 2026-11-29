import { describe, expect, it } from 'vitest';
import type { Event, SessionInfo } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession, reduce } from './reducer';
import { parseNativeSubagents } from './nativeAgents';

const info: SessionInfo = {
  id: 'parent', title: 'Parent', project_path: '/project', state: 'running', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};

const activity = (activityKind: string, agentPath: string, agentThreadId: string) => JSON.stringify({ activityKind, agentPath, agentThreadId });
const started = (id: string, name: string, args: string): Event => ({ type: 'ToolCallStarted', message_id: 'm', call_id: id, name, arguments: args, title: null, kind: null });
const finished = (id: string): Event => ({ type: 'ToolCallFinished', call_id: id, result: { kind: 'text', text: '' }, is_error: false });

function restore(events: Event[]) {
  return events.reduce((state, event, index) => reduce(state, event, 100 + index), emptySession(info));
}

describe('native subagent activity', () => {
  it('restores rows by thread id and marks only the matching completed agent done', () => {
    const parent = restore([
      started('start-a', 'Start subagent research', activity('started', '/root/research', 'thread-a')),
      finished('start-a'),
      started('start-b', 'Start subagent review', activity('started', '/root/review', 'thread-b')),
      finished('start-b'),
      started('interact-a', 'Interact with subagent research', activity('interacted', '/root/research', 'thread-a')),
      finished('interact-a'),
      started('complete-a', 'Complete subagent research', activity('completed', '/root/research', 'thread-a')),
      finished('complete-a'),
      started('interact-after-complete', 'Interact with subagent research', activity('interacted', '/root/research', 'thread-a')),
      finished('interact-after-complete'),
    ]);

    expect(parseNativeSubagents(parent.items)).toEqual([
      expect.objectContaining({ id: 'thread-a', name: 'research', engineNative: true, status: 'unknown' }),
      expect.objectContaining({ id: 'thread-b', name: 'review', engineNative: true, status: 'running' }),
    ]);
  });

  it('ignores unrelated tools, null data, malformed data, and completion without a matching start', () => {
    const parent = restore([
      started('shell', 'shell', '{"command":"echo hi"}'),
      finished('shell'),
      started('orphan', 'Complete subagent missing', activity('completed', '/root/missing', 'missing-thread')),
      finished('orphan'),
      started('null', 'Start subagent null', 'null'),
      finished('null'),
      started('primitive', 'Start subagent primitive', 'true'),
      finished('primitive'),
      started('bad', 'Start subagent malformed', '{'),
      finished('bad'),
      started('wrong', 'Start subagent wrong', activity('interacted', '/root/wrong', 'wrong-thread')),
      finished('wrong'),
    ]);

    expect(parseNativeSubagents(parent.items)).toEqual([]);
  });
});
