// The demo's project groups, kept in memory like the core keeps them. With ?groups=1 the
// demo starts with three: two with sessions (one holding a subsession) and a folded one.
import type { Command, ProjectGroup, ResponseData, SessionInfo } from '../protocol/types';

interface Host {
  sessions(): SessionInfo[];
  /** Replaces the session's info and, unless `quiet`, tells the clients. */
  update(info: SessionInfo, quiet?: boolean): void;
}

const DEMO: [ProjectGroup, string[]][] = [
  [{ id: 'g-work', name: 'Work', order: 0, collapsed: false, created_at: 1 }, ['demo-1', 'demo-3', 'demo-17']],
  [{ id: 'g-release', name: 'Release 0.3', order: 1, collapsed: false, created_at: 2 }, ['demo-5', 'demo-11', 'demo-12', 'demo-18']],
  [{ id: 'g-free', name: 'Freelance', order: 2, collapsed: true, created_at: 3 }, ['demo-10', 'demo-8']],
];

export class GroupsMock {
  private groups: ProjectGroup[] = [];
  private seq = 0;

  constructor(
    params: URLSearchParams,
    private host: Host,
  ) {
    if (!params.has('groups')) return;
    this.groups = DEMO.map(([g]) => g);
    for (const s of host.sessions()) {
      const demo = DEMO.find(([, ids]) => ids.includes(s.id));
      if (demo) host.update({ ...s, group_id: demo[0].id }, true);
    }
  }

  /** The group a new session gets: its parent's, or the one asked for if it exists. */
  groupFor(parentId: string | null | undefined, asked: string | null | undefined): string | null {
    if (parentId) return this.host.sessions().find((s) => s.id === parentId)?.group_id ?? null;
    return asked && this.groups.some((g) => g.id === asked) ? asked : null;
  }

  private list(): ResponseData {
    return { type: 'ProjectGroups', groups: [...this.groups].sort((a, b) => a.order - b.order) };
  }

  private known(id: string) {
    const g = this.groups.find((x) => x.id === id);
    if (!g) throw new Error('This project does not exist any more.');
    return g;
  }

  private name(name: string) {
    const clean = name.split(/\s+/).filter(Boolean).join(' ');
    if (!clean) throw new Error('A project needs a name.');
    if ([...clean].length > 60) throw new Error('A project name has 60 characters at most.');
    return clean;
  }

  private move(sessionId: string, groupId: string | null) {
    const all = this.host.sessions();
    let root = all.find((s) => s.id === sessionId);
    if (!root) throw new Error('This session does not exist.');
    while (root.parent_id && all.some((s) => s.id === root!.parent_id)) root = all.find((s) => s.id === root!.parent_id)!;
    const tree = [root.id];
    for (let i = 0; i < tree.length; i++) for (const s of all) if (s.parent_id === tree[i] && !tree.includes(s.id)) tree.push(s.id);
    // Moving is not working on a session: its time stays.
    for (const s of all) if (tree.includes(s.id) && (s.group_id ?? null) !== groupId) this.host.update({ ...s, group_id: groupId });
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'ListProjectGroups':
        return this.list();
      case 'CreateProjectGroup': {
        const order = this.groups.reduce((m, g) => Math.max(m, g.order + 1), 0);
        this.groups.push({ id: `g-${++this.seq}`, name: this.name(cmd.name), order, collapsed: false, created_at: Date.now() });
        return this.list();
      }
      case 'RenameProjectGroup': {
        const name = this.name(cmd.name);
        this.known(cmd.group_id).name = name;
        return this.list();
      }
      case 'SetProjectGroupCollapsed':
        this.known(cmd.group_id).collapsed = cmd.collapsed;
        return this.list();
      case 'ReorderProjectGroups': {
        const ids = cmd.group_ids.filter((id) => this.groups.some((g) => g.id === id));
        const rest = [...this.groups].sort((a, b) => a.order - b.order).filter((g) => !ids.includes(g.id)).map((g) => g.id);
        [...new Set([...ids, ...rest])].forEach((id, order) => (this.known(id).order = order));
        return this.list();
      }
      case 'DeleteProjectGroup':
        this.known(cmd.group_id);
        for (const s of this.host.sessions()) if (s.group_id === cmd.group_id) this.host.update({ ...s, group_id: null });
        this.groups = this.groups.filter((g) => g.id !== cmd.group_id);
        return this.list();
      case 'MoveSessionToGroup':
        if (cmd.group_id) this.known(cmd.group_id);
        this.move(cmd.session_id, cmd.group_id);
        return this.list();
      default:
        return null;
    }
  }
}
