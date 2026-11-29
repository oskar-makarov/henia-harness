// The user's terminals: tabs of shells opened in the project folder by the desktop shell.
// Only the desktop app has them; the phone and a browser on a bare core do not. On demo
// data a stand-in shell answers, for the screenshots.
import { create } from 'zustand';
import { isDesktop } from '../transport';
import { saveWorkspace } from './workspace';

export const DEMO_TERMINAL = !isDesktop && (new URLSearchParams(globalThis.location?.search ?? '').has('mock') || import.meta.env.VITE_TRANSPORT === 'mock');
export const terminalsAvailable = isDesktop || DEMO_TERMINAL;

const SHELL_KEY = 'henia.terminal.shell';

export function preferredShell(): string {
  try {
    return localStorage.getItem(SHELL_KEY) ?? 'powershell';
  } catch {
    return 'powershell';
  }
}

export function setPreferredShell(id: string) {
  try {
    localStorage.setItem(SHELL_KEY, id);
  } catch {
    // For this run only.
  }
}

/** A running shell: send keys, resize, close; its output goes to `onData`. */
export interface Pty {
  write(data: string): void;
  resize(cols: number, rows: number): void;
  close(): void;
}

const invoke = async <T,>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

export async function shells(): Promise<{ id: string; available: boolean }[]> {
  return isDesktop ? invoke('pty_shells') : [{ id: 'powershell', available: true }, { id: 'cmd', available: true }, { id: 'gitbash', available: true }];
}

/** Starts a shell. `onData` gets its output; an empty chunk means it ended. */
export async function openPty(cwd: string, cols: number, rows: number, onData: (bytes: Uint8Array) => void): Promise<Pty> {
  if (!isDesktop) return demoPty(cwd, onData);
  const { Channel, invoke: call } = await import('@tauri-apps/api/core');
  const output = new Channel<ArrayBuffer>();
  output.onmessage = (chunk) => onData(new Uint8Array(chunk));
  const id = await call<number>('pty_open', { cwd, shell: preferredShell(), cols, rows, output });
  return {
    write: (data) => void call('pty_write', { id, data }).catch(() => undefined),
    resize: (c, r) => void call('pty_resize', { id, cols: c, rows: r }).catch(() => undefined),
    close: () => void call('pty_close', { id }).catch(() => undefined),
  };
}

/** A pretend PowerShell on demo data: a prompt, the typed line back, a few answers. */
function demoPty(cwd: string, onData: (bytes: Uint8Array) => void): Pty {
  const enc = new TextEncoder();
  const out = (s: string) => onData(enc.encode(s));
  const prompt = () => out(`\x1b[32mPS\x1b[0m ${cwd}> `);
  const answers: Record<string, string> = {
    'git status': 'On branch feat/session-queue\r\nChanges not staged for commit:\r\n  \x1b[31mmodified:   crates/core/src/session/runner.rs\x1b[0m\r\n\r\nUntracked files:\r\n  \x1b[31mcrates/core/src/session/queue.rs\x1b[0m\r\n',
    'cargo test -p henia-core queue': '   Compiling henia-core v0.1.0\r\n    Finished test profile in 4.2s\r\n     Running unittests\r\nrunning 6 tests\r\ntest result: \x1b[32mok\x1b[0m. 6 passed; 0 failed\r\n',
  };
  let line = '';
  setTimeout(() => {
    out('Windows PowerShell\r\n\r\n');
    prompt();
  }, 50);
  return {
    write(data) {
      for (const ch of data) {
        if (ch === '\r') {
          out('\r\n');
          if (line.trim()) out(answers[line.trim()] ?? `${line.trim()}: the demo shell only knows a few commands\r\n`);
          line = '';
          prompt();
        } else if (ch === '\x7f') {
          if (line) {
            line = line.slice(0, -1);
            out('\b \b');
          }
        } else if (ch >= ' ') {
          line += ch;
          out(ch);
        }
      }
    },
    resize: () => undefined,
    close: () => undefined,
  };
}

/** Opens the Terminal tab with a new shell in the project folder. */
export function newTerminal(setPanel: (open: boolean, tab: 'terminal') => void, project: string) {
  if (!terminalsAvailable || !project) return;
  useTerminals.getState().open(project);
  setPanel(true, 'terminal');
}

// ---------- Tabs ----------

export interface TermTab {
  key: string;
  /** "1", "2" and so on in the tab title. */
  n: number;
  cwd: string;
}

interface TermState {
  tabs: TermTab[];
  /** `agent` for the agent's commands, else a tab key. */
  active: string;
  open(cwd: string): string;
  close(key: string): void;
  select(key: string): void;
}

let counter = 0;

const remember = (tabs: TermTab[]) =>
  saveWorkspace((w) => {
    w.terminals = {};
    for (const t of tabs) w.terminals[t.cwd] = (w.terminals[t.cwd] ?? 0) + 1;
  });

export const useTerminals = create<TermState>((set, get) => ({
  tabs: [],
  active: 'agent',
  open(cwd) {
    const key = `t${++counter}`;
    const n = Math.max(0, ...get().tabs.map((t) => t.n)) + 1;
    const tabs = [...get().tabs, { key, n, cwd }];
    set({ tabs, active: key });
    remember(tabs);
    return key;
  },
  close(key) {
    const tabs = get().tabs.filter((t) => t.key !== key);
    set({ tabs, active: get().active === key ? (tabs[tabs.length - 1]?.key ?? 'agent') : get().active });
    remember(tabs);
  },
  select: (active) => set({ active }),
}));
