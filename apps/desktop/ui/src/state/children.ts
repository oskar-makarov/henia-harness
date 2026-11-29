// Subagents are child sessions of the core: a delegate tool call starts them, each with
// its own events. This turns a child session into the row the feed and the panel show.
import type { SessionInfo } from '../protocol/types';
import type { FeedItem } from './reducer';
import type { Subagent, SubagentLine, SubagentStatus } from './view';
import { useApp } from './store';
import { t } from '../i18n';
import { parseNativeSubagents } from './nativeAgents';

const STATUS: Record<SessionInfo['state'], SubagentStatus> = {
  running: 'running',
  waiting_for_user: 'waiting',
  waiting_for_limit: 'paused',
  needs_balance: 'paused',
  done: 'done',
  error: 'failed',
  idle: 'stopped',
};

/** What a child's own feed says, as short lines. */
function lines(items: FeedItem[]): SubagentLine[] {
  return items.flatMap((it): SubagentLine[] => {
    if (it.type === 'user') return [{ kind: 'user', text: it.text }];
    if (it.type === 'assistant' && it.text) return [{ kind: 'text', text: it.text }];
    if (it.type === 'tools') return it.calls.map((c) => ({ kind: 'tool', text: c.title || c.label }));
    return [];
  });
}

/** The children of a delegate call, or of a session when `callId` is null, as subagent rows. */
export function useChildren(parentId: string | null, callId: string | null): Subagent[] {
  const summaries = useApp((s) => s.summaries);
  const activity = useApp((s) => s.activity);
  const sessions = useApp((s) => s.sessions);
  const providers = useApp((s) => s.providers);
  const children = summaries
    .filter((s) => (callId ? s.parent_call_id === callId : s.parent_id === parentId && s.kind === 'subagent'))
    .sort((a, b) => a.created_at - b.created_at)
    .map((s) => {
      const items = sessions[s.id]?.items;
      const feed = items ? lines(items) : [];
      const said = feed.filter((l) => l.kind === 'text');
      const engine = s.engine.kind === 'agent' ? (s.engine.agent_name ?? s.engine.agent_id ?? '') : (providers.find((p) => p.id === s.provider_id)?.name ?? '');
      const status = STATUS[s.state];
      const a = activity[s.id];
      const parent = summaries.find((p) => p.id === s.parent_id);
      const elsewhere = parent?.limit_wait && status === 'running' && parent.limit_wait.engine !== (s.engine.kind === 'agent' ? `agent:${s.engine.agent_id}` : `provider:${s.provider_id}`);
      return {
        id: s.id,
        name: s.title,
        engineNative: false,
        subsession: s.kind === 'subsession',
        model: s.model ?? '',
        engine,
        status,
        action: elsewhere ? t('sub.continuesOn', { engine }) : (a?.action ?? ''),
        tokens_in: a?.tokens_in ?? 0,
        tokens_out: a?.tokens_out ?? 0,
        feed,
        summary: status === 'done' && said.length ? said[said.length - 1].text : null,
      };
    });
  const native = !callId && parentId ? parseNativeSubagents(sessions[parentId]?.items ?? []) : [];
  return [...children, ...native];
}
