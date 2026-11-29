import type { FeedItem, SessionState, ToolCall } from '../state/reducer';
import { queuedChildReport } from './childReport';

export type ActionItem = Extract<FeedItem, { type: 'tools' | 'assistant' | 'child_report' }>;
export type FeedRow = { type: 'item'; item: FeedItem } | { type: 'actions'; id: string; items: ActionItem[]; pending?: SessionState['queued'] };

type Answer = Extract<FeedItem, { type: 'assistant' }>;
const split = new WeakMap<Answer, { action: Answer; answer: Answer }>();

/** Preserve memoized historical message views while new tokens arrive. */
function parts(item: Answer) {
  let cached = split.get(item);
  if (!cached) {
    cached = { action: item.text ? { ...item, text: '' } : item, answer: item.reasoning ? { ...item, reasoning: '' } : item };
    split.set(item, cached);
  }
  return cached;
}

/** Keep answers and questions visible, while adjacent internal steps share one disclosure. */
export function groupFeed(items: FeedItem[], queued: SessionState['queued'] = []): FeedRow[] {
  const rows: FeedRow[] = [];
  const action = (item: ActionItem) => {
    const last = rows.at(-1);
    if (last?.type === 'actions') last.items.push(item);
    else rows.push({ type: 'actions', id: `actions-${item.id}`, items: [item] });
  };
  for (const item of items) {
    if (item.type === 'tools' || item.type === 'child_report') action(item);
    else if (item.type === 'assistant') {
      if (item.reasoning || !item.text) action(parts(item).action);
      if (item.text) rows.push({ type: 'item', item: parts(item).answer });
    } else rows.push({ type: 'item', item });
  }
  const pending = queued.filter((input) => input.state !== 'delivered' && queuedChildReport(input));
  if (pending.length) {
    const last = rows.at(-1);
    if (last?.type === 'actions') last.pending = pending;
    else rows.push({ type: 'actions', id: `pending-actions-${pending[0].queue_id}`, items: [], pending });
  }
  return rows;
}

/** What a folded run of actions did, in a few counts: reads, edits, commands and failures. */
export function actionSummary(calls: ToolCall[]) {
  const sum = { read: 0, edited: 0, ran: 0, failed: 0 };
  for (const call of calls) {
    if (call.is_error && call.result) sum.failed++;
    if (call.view === 'read' || call.view === 'search') sum.read++;
    else if (call.view === 'edit') sum.edited++;
    else if (call.view === 'run') sum.ran++;
  }
  return sum;
}
