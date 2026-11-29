// The first-run setup: which steps apply, and where a setup closed half way stopped.

export type StepId = 'welcome' | 'privacy' | 'how' | 'agents' | 'api' | 'defaults' | 'memory' | 'import' | 'project' | 'done';

/** Kept between runs, so a setup closed half way continues where it stopped. */
export interface Setup {
  step: StepId;
  cli: boolean;
  api: boolean;
  /** The user picked the paths, or they are still the guess from what was found. */
  pathsChosen: boolean;
  agentId: string | null;
  providerId: string | null;
  folder: string | null;
  sample: boolean;
  done: boolean;
  /** When this run of the setup began, for how long it took. */
  startedAt: number | null;
  /** How many MCP servers and skills the import step brought over. */
  importedMcp: number;
  importedSkills: number;
}

const KEY = 'henia.setup';
export const FRESH: Setup = { step: 'welcome', cli: false, api: true, pathsChosen: false, agentId: null, providerId: null, folder: null, sample: false, done: false, startedAt: null, importedMcp: 0, importedSkills: 0 };

export function readSetup(): Setup | null {
  try {
    const raw = localStorage.getItem(KEY);
    return raw ? { ...FRESH, ...(JSON.parse(raw) as Partial<Setup>) } : null;
  } catch {
    return null;
  }
}

export function writeSetup(s: Setup) {
  try {
    localStorage.setItem(KEY, JSON.stringify(s));
  } catch {
    // Storage may be blocked: the setup then just starts over next time.
  }
}

/** Starts the setup again from the first step, as Settings does with Run setup again. */
export function restartSetup() {
  writeSetup(FRESH);
}

/** The steps for the chosen paths; import only when something was found. */
export function stepsFor(s: Pick<Setup, 'cli' | 'api'>, canImport: boolean): StepId[] {
  return ['welcome', 'privacy', 'how', ...(s.cli ? ['agents' as const] : []), ...(s.api ? ['api' as const] : []), 'defaults', 'memory', ...(canImport ? ['import' as const] : []), 'project', 'done'];
}

/**
 * Where the setup may stand. Nothing after the question about usage data opens before it
 * is answered: a setup saved further on comes back to the question.
 */
export function reachable(steps: StepId[], wanted: StepId, consentDecided: boolean): StepId {
  const at = Math.max(0, steps.indexOf(wanted));
  const gate = steps.indexOf('privacy');
  return !consentDecided && gate >= 0 && at > gate ? 'privacy' : steps[at];
}

/** The footer of a step: its main button, if any, and whether Skip shows. */
export interface Footer {
  primary: { label: 'setup.getStarted' | 'setup.continue' | 'setup.start'; enabled: boolean } | null;
  skip: boolean;
}

/**
 * What the footer offers. On the question about usage data there is neither Continue nor
 * Skip, and so Enter does nothing: the answer itself is the way on. Only a core that cannot
 * keep the answer (and so sends nothing) lets the setup go on without one.
 */
export function footerFor(step: StepId, o: { ready: boolean; optional: boolean; imported: boolean; coreKeepsAnswer: boolean }): Footer {
  if (step === 'privacy') return { primary: o.coreKeepsAnswer ? null : { label: 'setup.continue', enabled: true }, skip: false };
  const skip = o.optional && !o.ready;
  if (step === 'welcome') return { primary: { label: 'setup.getStarted', enabled: true }, skip };
  if (step === 'import' && !o.imported) return { primary: { label: 'setup.continue', enabled: true }, skip };
  if (step === 'done') return { primary: { label: 'setup.start', enabled: o.ready }, skip };
  return { primary: { label: 'setup.continue', enabled: o.ready }, skip };
}

/** The names the list of collected data uses for the steps. */
export const STEP_NAME = { welcome: 'welcome', privacy: 'privacy', how: 'how', agents: 'agents', api: 'provider', defaults: 'defaults', memory: 'memory', import: 'import', project: 'project', done: 'ready' } as const satisfies Record<StepId, string>;
