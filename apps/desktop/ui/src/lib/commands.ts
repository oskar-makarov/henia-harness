// The command registry: what the palette (Ctrl+K) lists and what the composer offers
// after a slash. Any feature adds its own commands with `register` or a whole list with
// `registerSource`, and both places pick them up. See docs/commands.md.

/** Groups in the order the palette shows them. A feature may use its own group name. */
export const GROUPS = ['actions', 'sessions', 'projects', 'skills', 'mcp'] as const;
export type Group = (typeof GROUPS)[number] | (string & {});

export interface AppCommand {
  /** Unique. Commands of a source get ids of their own, such as `session:<id>`. */
  id: string;
  /** In the language of the interface, read when shown. */
  title: () => string;
  group: Group;
  icon?: string;
  /** More words the search matches, such as other names of the action. */
  keywords?: () => string;
  /** Shown on the right: a shortcut or a detail. */
  hint?: () => string;
  /** The word after the slash in the composer, without the slash: `model` for /model. */
  slash?: string;
  /** What may follow the slash word, shown in the list: `<model>`. */
  slashArgs?: () => string;
  /** False hides the command, for example /model in a session run by an external agent. */
  when?: () => boolean;
  /** A list to pick from next, shown as a second page of the palette. */
  children?: () => AppCommand[] | Promise<AppCommand[]>;
  /** `arg` is the text after the slash word; empty from the palette. */
  run?: (arg: string) => void | Promise<void>;
}

/** Lists that change: sessions, projects, skills, tools. Read each time the palette opens. */
export type Source = () => AppCommand[] | Promise<AppCommand[]>;

const commands = new Map<string, AppCommand>();
const sources = new Map<string, Source>();
const listeners = new Set<() => void>();
let version = 0;

const changed = () => {
  version++;
  listeners.forEach((l) => l());
};

/** Adds a command; the function it returns takes it away again. */
export function register(command: AppCommand): () => void {
  commands.set(command.id, command);
  changed();
  return () => {
    if (commands.get(command.id) === command) {
      commands.delete(command.id);
      changed();
    }
  };
}

/** A registered command by its slash word, at once: for text sent before the list loaded. */
export function commandBySlash(slash: string): AppCommand | undefined {
  return [...commands.values()].find((c) => c.slash === slash && (!c.when || c.when()));
}

/** Adds a list of commands computed when needed. */
export function registerSource(name: string, source: Source): () => void {
  sources.set(name, source);
  changed();
  return () => {
    if (sources.get(name) === source) {
      sources.delete(name);
      changed();
    }
  };
}

export const subscribeCommands = (listener: () => void) => {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
};
export const commandsVersion = () => version;

const visible = (c: AppCommand) => !c.when || c.when();

/** The fixed commands that apply right now. */
export const staticCommands = (): AppCommand[] => [...commands.values()].filter(visible);

/** Every command that applies right now, the lists of the sources included. A failing source is left out. */
export async function allCommands(onUpdate?: (commands: AppCommand[]) => void): Promise<AppCommand[]> {
  const lists: AppCommand[][] = [];
  const current = () => [...staticCommands(), ...lists.flat()];
  onUpdate?.(current());
  await Promise.all([...sources.values()].map(async (s, i) => {
    lists[i] = (await Promise.resolve().then(s).catch(() => [])).filter(visible);
    onUpdate?.(current());
  }));
  return current();
}

/** Commands that have a slash word, for the composer. */
export async function slashCommands(onUpdate?: (commands: AppCommand[]) => void): Promise<AppCommand[]> {
  return (await allCommands(onUpdate && ((list) => onUpdate(list.filter((c) => c.slash))))).filter((c) => c.slash);
}

// ---------- Fuzzy search ----------

export interface Match {
  score: number;
  /** Positions in the title that matched, for highlighting. */
  hits: number[];
}

const isBoundary = (text: string, i: number) => i === 0 || /[\s\-_/.:]/.test(text[i - 1]) || (text[i] !== text[i].toLowerCase() && text[i - 1] === text[i - 1].toLowerCase());

/**
 * Finds the letters of `query` in `text` in order. Letters at word starts and letters in a
 * row score more; a gap scores less. `null` when the letters are not all there.
 */
export function fuzzy(query: string, text: string): Match | null {
  const q = query.toLowerCase().replace(/\s+/g, '');
  if (!q) return { score: 0, hits: [] };
  const lower = text.toLowerCase();
  // A plain substring wins over scattered letters.
  const at = lower.indexOf(q);
  if (at >= 0) {
    const hits = Array.from({ length: q.length }, (_, k) => at + k);
    return { score: 100 + (isBoundary(text, at) ? 30 : 0) - at - (text.length - q.length) * 0.1, hits };
  }
  const hits: number[] = [];
  let score = 0;
  let last = -1;
  for (const ch of q) {
    let i = lower.indexOf(ch, last + 1);
    // Prefer the next word start that has the letter, when there is one.
    for (let j = i; j >= 0; j = lower.indexOf(ch, j + 1)) {
      if (isBoundary(text, j)) {
        i = j;
        break;
      }
    }
    if (i < 0) return null;
    score += isBoundary(text, i) ? 10 : 1;
    if (last >= 0 && i === last + 1) score += 5;
    if (last >= 0) score -= Math.min(5, i - last - 1) * 0.5;
    hits.push(i);
    last = i;
  }
  return { score, hits };
}

/** Commands ranked for a query: title first, then keywords and group. */
export function rank(query: string, list: AppCommand[]): { command: AppCommand; hits: number[] }[] {
  if (!query.trim()) return list.map((command) => ({ command, hits: [] }));
  const out: { command: AppCommand; hits: number[]; score: number }[] = [];
  for (const command of list) {
    const title = command.title();
    const byTitle = fuzzy(query, title);
    const slash = command.slash ? fuzzy(query.replace(/^\//, ''), command.slash) : null;
    const extra = fuzzy(query, `${command.keywords?.() ?? ''} ${command.slash ?? ''}`);
    const score = Math.max(byTitle?.score ?? -Infinity, (slash?.score ?? -Infinity) - 1, (extra?.score ?? -Infinity) - 20);
    if (score > -Infinity) out.push({ command, hits: byTitle?.hits ?? [], score });
  }
  return out.sort((a, b) => b.score - a.score);
}

/** Splits `/name rest` into the slash word and its argument; `null` for other text. */
export function parseSlash(text: string): { name: string; arg: string } | null {
  const m = /^\/([\p{L}\p{N}_:.-]*)(?:\s+([\s\S]*))?$/u.exec(text);
  return m ? { name: m[1], arg: (m[2] ?? '').trim() } : null;
}
