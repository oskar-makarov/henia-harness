// What the Quick Entry window and the main window say to each other, as Tauri events.

export interface QuickModel {
  provider_id: string;
  provider: string;
  model: string;
}

/** The main window's answer to `quick:hello`. */
export interface QuickState {
  theme: 'dark' | 'light';
  /** The interface scale of the main window, which the quick window takes over. */
  scale: number;
  /** The session "Continue" goes to: the open one, else the newest. */
  last: { id: string; title: string } | null;
  /** A new session needs a project; without one only "Continue" works. */
  project: string | null;
  models: QuickModel[];
  /** The model a new session starts with. */
  model: { provider_id: string; model: string } | null;
}

export interface QuickSubmit {
  text: string;
  target: 'new' | 'last';
  model: { provider_id: string; model: string } | null;
}

export const QUICK_HELLO = 'quick:hello';
export const QUICK_STATE = 'quick:state';
export const QUICK_SUBMIT = 'quick:submit';
export const QUICK_SHOWN = 'quick:shown';
