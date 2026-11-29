// How full long-term memory is, from what memory_usage reports.
import { describe, expect, it } from 'vitest';
import type { MemoryUsage } from '@protocol/MemoryUsage';
import { usageLevel } from './lib/memory';
import { MockMemory } from './transport/mockPrivacy';

const usage = (records_used: number, records_limit: number | null, extra: Partial<MemoryUsage> = {}): MemoryUsage => ({
  plan: 'free', plan_name: 'Free', records_used, records_limit, warn_at: 0.8, over_limit: false, upgrade_url: 'https://gaim.test/up', updated_at: null, ...extra,
});

describe('memory usage', () => {
  it('is near from the warning share on and full at the limit or when saves are refused', () => {
    expect(usageLevel(usage(312, 1000))).toBe('ok');
    expect(usageLevel(usage(799, 1000))).toBe('ok');
    expect(usageLevel(usage(800, 1000))).toBe('near');
    expect(usageLevel(usage(950, 1000, { warn_at: 0.96 }))).toBe('ok');
    expect(usageLevel(usage(1000, 1000))).toBe('full');
    expect(usageLevel(usage(10, 1000, { over_limit: true }))).toBe('full');
  });

  it('never warns on a plan without a limit', () => {
    expect(usageLevel(usage(1_000_000, null))).toBe('ok');
  });

  it('is absent from the status when the server has no usage tool', () => {
    const memory = new MockMemory(1, 'connected');
    expect(memory.status().usage).toBeNull();
    expect(memory.status().tools.some((t) => t.name === 'memory_usage')).toBe(false);
  });
});
