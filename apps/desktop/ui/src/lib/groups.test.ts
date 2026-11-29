import { describe, expect, it } from 'vitest';
import type { ProjectGroup, SessionInfo } from '../protocol/types';
import { groupRows, shifted } from './groups';

const group = (id: string, order: number): ProjectGroup => ({ id, name: id, order, collapsed: false, created_at: order });
const row = (id: string, group_id: string | null = null) => ({ id, group_id }) as SessionInfo;

describe('project groups in the sidebar', () => {
  const groups = [group('free', 1), group('work', 0), group('empty', 2)];
  const rows = [row('a', 'work'), row('b'), row('c', 'free'), row('d', 'gone'), row('e', 'work')];

  it('sorts groups by their order and keeps empty ones', () => {
    const { sections, ungrouped } = groupRows(rows, groups, false);
    expect(sections.map((s) => [s.group.id, s.rows.map((r) => r.id)])).toEqual([
      ['work', ['a', 'e']],
      ['free', ['c']],
      ['empty', []],
    ]);
    // A session whose group was deleted is listed with the ungrouped ones.
    expect(ungrouped.map((r) => r.id)).toEqual(['b', 'd']);
  });

  it('hides groups without a match while searching', () => {
    expect(groupRows([row('c', 'free')], groups, true).sections.map((s) => s.group.id)).toEqual(['free']);
  });

  it('moves a group one place up or down', () => {
    expect(shifted(groups, 'free', -1)).toEqual(['free', 'work', 'empty']);
    expect(shifted(groups, 'empty', 1)).toEqual(['work', 'free', 'empty']);
  });
});
