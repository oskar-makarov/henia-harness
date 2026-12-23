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

type Turn = Extract<FeedItem, { type: 'turn' }>;
type Gate = Extract<FeedItem, { type: 'gate' }>;
const carded = new WeakMap<Turn, { gate: Gate; turn: Turn }>();

/** The turn with its last checks inside its card: they are not told twice. */
function withGate(turn: Turn, gate: Gate): Turn {
  let cached = carded.get(turn);
  if (cached?.gate !== gate) {
    cached = { gate, turn: { ...turn, gate: gate.gate } };
    carded.set(turn, cached);
  }
  return cached.turn;
}

/** Takes the line of the turn's last checks out of the rows. */
function takeGate(rows: FeedRow[]): Gate | null {
  for (let i = rows.length - 1; i >= 0; i--) {
    const row = rows[i];
    if (row.type !== 'item') continue;
    if (row.item.type === 'user' || row.item.type === 'turn') return null;
    if (row.item.type !== 'gate') continue;
    if (!row.item.gate.passed && !row.item.gate.gave_up) return null;
    rows.splice(i, 1);
    return row.item;
  }
  return null;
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
    } else if (item.type === 'turn' && item.evidence) {
      const gate = takeGate(rows);
      rows.push({ type: 'item', item: gate ? withGate(item, gate) : item });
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
