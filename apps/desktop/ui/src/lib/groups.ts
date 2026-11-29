// Project groups in the sidebar: which top-level rows go into which group. A child row is
// drawn under its parent, so only the rows at the top of the list are sorted here.
import type { ProjectGroup, SessionInfo } from '../protocol/types';

export interface GroupSection {
  group: ProjectGroup;
  rows: SessionInfo[];
}

/**
 * The groups in order with their rows, and the rows in no group. A session whose group is
 * gone counts as ungrouped. While searching, groups without a match are left out.
 */
export function groupRows(rows: SessionInfo[], groups: ProjectGroup[], searching: boolean): { sections: GroupSection[]; ungrouped: SessionInfo[] } {
  const known = new Set(groups.map((g) => g.id));
  const sections = [...groups]
    .sort((a, b) => a.order - b.order || a.created_at - b.created_at)
    .map((group) => ({ group, rows: rows.filter((s) => s.group_id === group.id) }))
    .filter((s) => !searching || s.rows.length > 0);
  const ungrouped = rows.filter((s) => !s.group_id || !known.has(s.group_id));
  return { sections, ungrouped };
}

/** The group ids with `id` moved one place up (-1) or down (1). */
export function shifted(groups: ProjectGroup[], id: string, by: -1 | 1): string[] {
  const ids = [...groups].sort((a, b) => a.order - b.order || a.created_at - b.created_at).map((g) => g.id);
  const i = ids.indexOf(id);
  const j = i + by;
  if (i < 0 || j < 0 || j >= ids.length) return ids;
  [ids[i], ids[j]] = [ids[j], ids[i]];
  return ids;
}
