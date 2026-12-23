// Shapes the UI draws that are not part of the wire protocol: the state of a queued
// message on the composer, a subagent row, and events the UI makes itself.
import type { TaskEvidence } from '@protocol/TaskEvidence';
import type { PermissionRequest } from '../protocol/types';

export type QueueState = 'queued' | 'sending' | 'delivered';

/** `paused`: waits for a limit together with its parent session. */
export type SubagentStatus = 'running' | 'waiting' | 'paused' | 'done' | 'failed' | 'stopped' | 'moved' | 'unknown';

/** Still at work: running, asking for approval or paused for a limit. */
export const isLive = (status: SubagentStatus) => status === 'running' || status === 'waiting' || status === 'paused';

/** One line of a subagent's own feed. */
export interface SubagentLine {
  kind: 'user' | 'text' | 'tool';
  text: string;
}

/** A child session of a delegate call, as its row shows it. */
export interface Subagent {
  id: string;
  name: string;
  /** Native agent activity recorded in the parent feed, not a Henia child session. */
  engineNative: boolean;
  subsession?: boolean;
  model: string;
  engine: string;
  status: SubagentStatus;
  /** What it is doing right now, for a running one. */
  action: string;
  tokens_in: number;
  tokens_out: number;
  feed: SubagentLine[];
  /** Its final answer, once done. */
  summary: string | null;
}

/** Events the UI makes itself. */
export type LocalEvent =
  | { type: 'PermissionAnswered'; request_id: string; decision: 'allow_once' | 'allow_always' | 'deny' | 'modify' | 'stopped' }
  | { type: 'QueueState'; queue_id: string; state: QueueState }
  | { type: 'QueueDropped'; queue_id: string }
  /** The evidence of the latest turns, compared with the files as they are now. */
  | { type: 'EvidenceRead'; evidence: TaskEvidence[] }
  /** A subagent asks: shown in its parent's feed, answered in the child's session. */
  | { type: 'ChildPermission'; request: PermissionRequest; from: string; owner: string };
