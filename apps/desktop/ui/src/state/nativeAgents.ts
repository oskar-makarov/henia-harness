import type { FeedItem } from './reducer';
import type { Subagent, SubagentStatus } from './view';

interface NativeActivity {
  id: string;
  name: string;
  startedAt: number;
  status: SubagentStatus;
}

const ACTIVITY_NAMES: Record<string, 'started' | 'interacted' | 'completed'> = {
  'Start subagent ': 'started',
  'Interact with subagent ': 'interacted',
  'Complete subagent ': 'completed',
};

/** Native Codex agents are observed through Henia's normalized activity tool calls. */
export function parseNativeSubagents(items: FeedItem[]): Subagent[] {
  const agents = new Map<string, NativeActivity>();
  for (const item of items) {
    if (item.type !== 'tools') continue;
    for (const call of item.calls) {
      const prefix = Object.keys(ACTIVITY_NAMES).find((value) => call.name.startsWith(value));
      if (!prefix) continue;
      let args: { activityKind?: unknown; agentPath?: unknown; agentThreadId?: unknown };
      try {
        args = JSON.parse(call.arguments) as typeof args;
      } catch {
        continue;
      }
      if (!args || typeof args !== 'object' || Array.isArray(args)) continue;
      const activity = args.activityKind;
      if (activity !== ACTIVITY_NAMES[prefix] || typeof args.agentThreadId !== 'string' || !args.agentThreadId) continue;
      const current = agents.get(args.agentThreadId);
      if (activity === 'started') {
        const pathName = typeof args.agentPath === 'string' ? args.agentPath.split(/[\\/]/).filter(Boolean).at(-1) : '';
        const name = call.name.slice(prefix.length).trim() || pathName || args.agentThreadId;
        agents.set(args.agentThreadId, { id: args.agentThreadId, name, startedAt: call.at, status: 'running' });
      } else if (current && activity === 'completed') {
        agents.set(args.agentThreadId, { ...current, status: 'done' });
      } else if (current && activity === 'interacted' && current.status === 'done') {
        // The adapter does not distinguish a status check from a follow-up, so the live state is unknown.
        agents.set(args.agentThreadId, { ...current, status: 'unknown' });
      }
    }
  }
  return [...agents.values()]
    .sort((a, b) => a.startedAt - b.startedAt)
    .map(({ id, name, status }) => ({
      id, name, engineNative: true, model: '', engine: '', status, action: '',
      tokens_in: 0, tokens_out: 0, feed: [], summary: null,
    }));
}
