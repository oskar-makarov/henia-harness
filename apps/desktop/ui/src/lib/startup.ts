// The start of the app, stage by stage: first the shell opening the core (the database,
// the sessions, the services, the local server), then the UI connecting and loading. The
// splash screen follows these stages, never a timer, and shows only when the start takes
// long enough to notice; a quick start goes straight to the window.
import { create } from 'zustand';

export type Stage = 'core' | 'moving' | 'database' | 'sessions' | 'services' | 'server' | 'connect' | 'load' | 'ready';

export const STAGES: Stage[] = ['core', 'moving', 'database', 'sessions', 'services', 'server', 'connect', 'load', 'ready'];

/** A start quicker than this shows no splash screen at all. */
export const SPLASH_AFTER = 400;

interface StartupState {
  stage: Stage;
  error: string | null;
  /** The splash screen is up. */
  splash: boolean;
  done: boolean;
  /** While the data folder moves: bytes copied and the total. */
  progress: [number, number] | null;
  /** The chosen data folder is not there: its path. */
  missing: string | null;
}

export const useStartup = create<StartupState>(() => ({ stage: 'core', error: null, splash: false, done: false, progress: null, missing: null }));

/** Screenshots hold the splash screen at a stage: `?splash=<stage>`. */
const held = (() => {
  const v = new URLSearchParams(globalThis.location?.search ?? '').get('splash');
  return v === 'error' || v === 'missing' || STAGES.includes(v as Stage) ? v : null;
})();

let show: () => void = () => undefined;

/** Starts the clock of the splash screen. `reveal` shows the window, which waits hidden. */
export function begin(reveal: () => void, now: (fn: () => void, ms: number) => void = (fn, ms) => void setTimeout(fn, ms)) {
  show = reveal;
  if (held) {
    useStartup.setState(
      held === 'error'
        ? { stage: 'database', error: 'database is locked', splash: true }
        : held === 'missing'
          ? { stage: 'core', missing: 'E:/Henia', splash: true }
          : { stage: held as Stage, splash: true, progress: held === 'moving' ? [41_231_000_000, 112_742_891_520] : null },
    );
    show();
    return;
  }
  now(() => {
    if (useStartup.getState().done) return;
    useStartup.setState({ splash: true });
    show();
  }, SPLASH_AFTER);
}

/** A stage began. Stages only move forward. */
export function reach(stage: Stage) {
  if (held) return;
  const s = useStartup.getState();
  if (STAGES.indexOf(stage) > STAGES.indexOf(s.stage)) useStartup.setState({ stage });
}

/** Everything is loaded: the window shows, the splash screen goes. */
export function finish() {
  if (held) return;
  reach('ready');
  useStartup.setState({ done: true });
  show();
}

/** The data folder moves before the core opens: bytes copied and the total. */
export function moving(progress: [number, number] | null) {
  if (held) return;
  useStartup.setState({ progress });
}

/** The chosen data folder is gone: the splash screen stays and asks where the data is. */
export function dataMissing(path: string) {
  if (held) return;
  useStartup.setState({ missing: path, splash: true });
  show();
}

/** The core could not open: the splash screen stays and says why. */
export function failStart(error: string) {
  if (held) return;
  useStartup.setState({ error, splash: true });
  show();
}
