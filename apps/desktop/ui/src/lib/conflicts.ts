// The files panel shows a copy's folder instead of the project while the user resolves
// the conflict markers the merge queue wrote there.
import { create } from 'zustand';
import { useApp } from '../state/store';

export interface ConflictFolder {
  /** The copy's top folder. */
  root: string;
  label: string;
  /** Relative to `root`. */
  files: string[];
  /** The merge queue item to retry when done. */
  itemId: string;
}

export const useConflicts = create<{ folder: ConflictFolder | null; show(folder: ConflictFolder): void; close(): void }>((set) => ({
  folder: null,
  show(folder) {
    set({ folder });
    useApp.getState().setPanel(true, 'files');
  },
  close() {
    set({ folder: null });
  },
}));
