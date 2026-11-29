import { describe, expect, it } from 'vitest';
import type { SessionInfo } from '../protocol/types';
import { sessionProject, withoutCopyProjects } from './sessionProject';

const row = (id: string, project_path: string, parent_id: string | null = null) => ({ id, project_path, parent_id }) as SessionInfo;

describe('isolated session navigation', () => {
  it('keeps a child and a nested child under the original project', () => {
    const parent = row('parent', 'H:/project');
    const child = row('child', 'C:/copies/one', parent.id);
    const nested = row('nested', 'C:/copies/two', child.id);
    const sessions = [nested, child, parent, row('other', 'H:/other')];
    expect(sessions.filter((s) => sessionProject(s, sessions) === parent.project_path).map((s) => s.id)).toEqual(['nested', 'child', 'parent']);
    expect(child.project_path).toBe('C:/copies/one');
  });

  it('keeps a child accessible when its parent is unavailable', () => {
    const child = row('child', 'C:/copies/one', 'missing');
    expect(sessionProject(child, [child])).toBe(child.project_path);
  });

  it('does not loop on malformed parent links', () => {
    const a = row('a', 'a', 'b');
    const b = row('b', 'b', 'a');
    expect(sessionProject(a, [a, b])).toBe('b');
  });

  it('cleans accidentally listed copies without removing user project folders', () => {
    const parent = row('parent', 'H:/project');
    const child = { ...row('child', 'C:/copies/one', parent.id), workspace_id: 'one' };
    const ordinary = row('ordinary', 'H:/another', parent.id);
    expect(withoutCopyProjects(['H:/project', 'C:/copies/one', 'H:/another', 'H:/empty'], [parent, child, ordinary])).toEqual(['H:/project', 'H:/another', 'H:/empty']);
    expect(withoutCopyProjects(['C:/copies/one'], [parent, child, row('main-copy', 'C:/copies/one')])).toEqual(['C:/copies/one']);
  });
});
