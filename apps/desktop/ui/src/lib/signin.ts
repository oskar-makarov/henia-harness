// Signing in to a CLI agent without a terminal: the core runs the agent's own sign-in and
// reports what the user must do. One dialog for the whole app, opened from the agent cards,
// the first run and a failed turn.
import { create } from 'zustand';
import type { AgentSignIn } from '@protocol/AgentSignIn';
import { transport } from '../transport';
import { shell } from './shell';

export const useSignIn = create<{
  /** The agent whose sign-in dialog is open. */
  open: { id: string; name: string } | null;
  /** The latest state per agent, kept after the dialog closes. */
  runs: Record<string, AgentSignIn>;
  /** Raised when a sign-in ends, so lists check the agents again. */
  finished: number;
  show(agent: { id: string; name: string }): void;
  close(): void;
}>((set) => ({
  open: null,
  runs: {},
  finished: 0,
  show: (agent) => set({ open: agent }),
  close: () => set({ open: null }),
}));

let listening = false;

/** Follows the core's sign-in events. Called once by the dialog. */
export function listenSignIns() {
  if (listening) return;
  listening = true;
  transport.subscribe((_id, e) => {
    if (e.type !== 'AgentSignInUpdated') return;
    const run = e.sign_in;
    useSignIn.setState((s) => ({ runs: { ...s.runs, [run.agent_id]: run }, finished: run.state === 'running' ? s.finished : s.finished + 1 }));
  });
}

/** Whether an agent's error means it is not signed in, in the words agents and Henia use. */
export const isSignInError = (message: string) => /sign(ed)? ?in|log(ged)? ?in|login|auth|oauth|credential|unauthori[sz]ed|\(401\)/i.test(message);

/** Opens the dialog and starts the agent's sign-in. Agents Henia cannot sign in to get a terminal. */
export async function startSignIn(agent: { id: string; name: string; can_sign_in?: boolean }) {
  if (agent.can_sign_in === false) return openTerminalSignIn(agent.id);
  listenSignIns();
  useSignIn.getState().show(agent);
  try {
    const { sign_in } = await transport.request({ type: 'StartAgentSignIn', agent_id: agent.id });
    useSignIn.setState((s) => ({ runs: { ...s.runs, [agent.id]: s.runs[agent.id]?.state === 'running' ? s.runs[agent.id] : sign_in } }));
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    useSignIn.setState((s) => ({ runs: { ...s.runs, [agent.id]: { agent_id: agent.id, agent_name: agent.name, state: 'failed', url: null, code: null, asks_for_code: false, message, output: [] } } }));
  }
}

/** The agent's own sign-in in a terminal, on the desktop. Rejects with the reason it cannot open. */
export async function openTerminalSignIn(id: string) {
  if (!shell) throw new Error('terminal');
  await shell.openSignIn(id);
}

/** Opens a sign-in page in the user's browser. */
export function openPage(url: string) {
  if (shell) void shell.openUrl(url);
  else window.open(url, '_blank', 'noopener');
}
