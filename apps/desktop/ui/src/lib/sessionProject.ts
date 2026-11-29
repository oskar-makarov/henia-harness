import type { SessionInfo } from '../protocol/types';

/** Isolated children belong to the parent's project in navigation, while their tools
 * keep using their own project_path. Missing parents keep the child accessible. */
export function sessionProject(session: SessionInfo, sessions: SessionInfo[]): string {
  const byId = new Map(sessions.map((s) => [s.id, s]));
  const seen = new Set([session.id]);
  let current = session;
  while (current.parent_id) {
    const parent = byId.get(current.parent_id);
    if (!parent || seen.has(parent.id)) break;
    seen.add(parent.id);
    current = parent;
  }
  return current.project_path;
}

/** Remove the managed copies older versions accidentally added to the folder picker.
 * A folder with its own main session remains a project. Used only during migration. */
export function withoutCopyProjects(paths: string[], sessions: SessionInfo[]): string[] {
  const roots = new Set(sessions.filter((s) => !s.parent_id).map((s) => s.project_path));
  const copies = new Set(sessions.filter((s) => s.parent_id && s.workspace_id && !roots.has(s.project_path)).map((s) => s.project_path));
  return paths.filter((path) => !copies.has(path));
}
