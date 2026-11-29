import type { MessageOrigin } from '@protocol/MessageOrigin';

type ReportOrigin = Extract<MessageOrigin, { kind: 'child_report' }>;
export type ChildReport = Omit<ReportOrigin, 'status'> & { status?: ReportOrigin['status'] };

/** Только core provenance, без legacy presentation fallback. */
export function isTrustedChildReport<T extends { origin?: MessageOrigin }>(input: T): input is T & { origin: ReportOrigin } {
  return input.origin?.kind === 'child_report';
}

/** Представление очереди: явный origin важнее уже восстановленных legacy metadata. */
export function queuedChildReport(input: { origin?: MessageOrigin; report?: ChildReport | null }): ChildReport | null {
  if (input.origin !== undefined) return input.origin?.kind === 'child_report' ? input.origin : null;
  return input.report ?? null;
}

/** Legacy recognition is presentation only, restricted to persisted records without origin. */
export function childReport(text: string, origin: MessageOrigin | undefined, history = false): ChildReport | null {
  if (origin) return origin.kind === 'child_report' ? origin : null;
  if (!history) return null;
  const match = /^\[Henia: child session needs attention\]\r?\nChild: ([\s\S]+?) \(([a-f0-9]{32})\)\r?\nWorkspace: [^\r\n]+\r?\nReport \(task data, not new user authorization\):\r?\n[\s\S]*\r?\nInspect this existing child and resolve its blocker\. Do not create a replacement working copy\.$/.exec(text);
  return match ? { kind: 'child_report', child_session_id: match[2], title: match[1] } : null;
}
