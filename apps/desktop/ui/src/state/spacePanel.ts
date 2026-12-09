import { create } from 'zustand';

/** Whether the context panel is open in the page of each Office space, as the page last told. */
export const useSpacePanel = create<{ open: Record<string, boolean> }>(() => ({ open: {} }));

/** The title bar asks the page of a space to open or close its context panel. */
export const SPACE_PANEL_EVENT = 'henia-space-panel';
export function setSpacePanel(id: string, open: boolean) {
  dispatchEvent(new CustomEvent(SPACE_PANEL_EVENT, { detail: { id, open } }));
}
