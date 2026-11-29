// Project groups: named folders of sessions in the sidebar, kept by the core. Every group
// command answers with the whole list, which replaces the one here.
import { create } from 'zustand';
import type { Command, ProjectGroup } from '../protocol/types';
import { remoteClient, transport } from '../transport';
import { shifted } from '../lib/groups';
import { useApp } from './store';

type GroupCommand = Extract<Command, { type: 'ListProjectGroups' | 'CreateProjectGroup' | 'RenameProjectGroup' | 'ReorderProjectGroups' | 'SetProjectGroupCollapsed' | 'DeleteProjectGroup' | 'MoveSessionToGroup' }>;

interface GroupsState {
  groups: ProjectGroup[];
  /** The sidebar shows a name field for a new group. */
  creating: boolean;
  /** The group whose name is being edited in the sidebar. */
  renaming: string | null;
  /** The group waiting for the user to confirm its deletion. */
  deleting: string | null;
  load(): void;
  startCreate(): void;
  stopCreate(): void;
  create(name: string): Promise<void>;
  startRename(id: string | null): void;
  rename(id: string, name: string): void;
  setCollapsed(id: string, collapsed: boolean): void;
  shift(id: string, by: -1 | 1): void;
  askDelete(id: string | null): void;
  remove(id: string): void;
  /** `null` takes the session out of every group. A child moves its whole tree. */
  moveSession(sessionId: string, groupId: string | null): void;
  newSessionIn(groupId: string): void;
}

export const useGroups = create<GroupsState>((set, get) => {
  /** Sends the command and takes the list it answers with; a failure shows as a toast. */
  const send = async (command: GroupCommand) => {
    try {
      const { groups } = await transport.request(command);
      set({ groups });
      return true;
    } catch (error) {
      useApp.getState().fail(error);
      return false;
    }
  };
  return {
    groups: [],
    creating: false,
    renaming: null,
    deleting: null,
    load() {
      // An older core does not know groups: the list then stays flat, without a toast.
      transport.request({ type: 'ListProjectGroups' }).then(({ groups }) => set({ groups }), () => undefined);
    },
    startCreate: () => !remoteClient && set({ creating: true, renaming: null }),
    stopCreate: () => set({ creating: false }),
    async create(name) {
      if (name.trim() && (await send({ type: 'CreateProjectGroup', name }))) set({ creating: false });
    },
    startRename: (renaming) => set({ renaming, creating: false }),
    rename(group_id, name) {
      set({ renaming: null });
      const current = get().groups.find((g) => g.id === group_id);
      if (name.trim() && current && name.trim() !== current.name) void send({ type: 'RenameProjectGroup', group_id, name });
    },
    setCollapsed(group_id, collapsed) {
      // Folding answers at once; the core keeps it for the next start.
      set((st) => ({ groups: st.groups.map((g) => (g.id === group_id ? { ...g, collapsed } : g)) }));
      if (!remoteClient) void send({ type: 'SetProjectGroupCollapsed', group_id, collapsed });
    },
    shift(id, by) {
      void send({ type: 'ReorderProjectGroups', group_ids: shifted(get().groups, id, by) });
    },
    askDelete: (deleting) => set({ deleting }),
    remove(group_id) {
      set({ deleting: null });
      void send({ type: 'DeleteProjectGroup', group_id });
    },
    moveSession(session_id, group_id) {
      void send({ type: 'MoveSessionToGroup', session_id, group_id });
    },
    newSessionIn(groupId) {
      if (get().groups.find((g) => g.id === groupId)?.collapsed) get().setCollapsed(groupId, false);
      void useApp.getState().newSession(undefined, undefined, groupId);
    },
  };
});
