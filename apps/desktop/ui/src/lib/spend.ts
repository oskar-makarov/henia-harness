import type { UsageReport, UsageTotals } from '../protocol/types';

const tokens = (u: UsageTotals) => u.input_tokens + u.output_tokens;

/** Requests Henia makes for its own work around the agent's, not for the user's task. */
export const SERVICE_PURPOSES = ['compaction', 'done gate', 'auto judge', 'relay summary'];

/** What service requests took of the report: tokens, cost and their share of all tokens. */
export function serviceShare(report: UsageReport): { tokens: number; cost: number; requests: number; percent: number } {
  const service = report.by_purpose.filter((g) => SERVICE_PURPOSES.includes(g.key));
  const used = service.reduce((a, g) => a + tokens(g.totals), 0);
  const all = tokens(report.total);
  return {
    tokens: used,
    cost: service.reduce((a, g) => a + g.totals.cost_usd, 0),
    requests: service.reduce((a, g) => a + g.totals.requests, 0),
    percent: all > 0 ? Math.round((used / all) * 100) : 0,
  };
}
