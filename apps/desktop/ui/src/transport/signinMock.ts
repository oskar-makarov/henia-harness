// Agents' own sign-in in the mock: the page, a one-time code or a code to paste back, as the
// real CLIs print them. Claude Code asks for a pasted code; the others show a device code
// and wait, as the real ones do until the user finishes in the browser.
import type { AgentSignIn } from '@protocol/AgentSignIn';
import type { Command } from '@protocol/Command';
import type { Event } from '@protocol/Event';
import type { ResponseData } from '@protocol/ResponseData';

const PAGES: Record<string, string> = {
  'claude-code': 'https://claude.com/cai/oauth/authorize?code=true&client_id=demo&response_type=code',
  codex: 'https://auth.openai.com/codex/device',
};

export class SignInMock {
  private runs = new Map<string, AgentSignIn>();
  private timers = new Map<string, ReturnType<typeof setTimeout>>();

  constructor(
    private emit: (sessionId: string, e: Event) => void,
    private agentName: (id: string) => string | null,
    private signedIn: (id: string) => void,
    private speed: () => number,
  ) {}

  handle(cmd: Command): Promise<ResponseData> | null {
    switch (cmd.type) {
      case 'StartAgentSignIn':
        return Promise.resolve(this.start(cmd.agent_id));
      case 'SendAgentSignInCode': {
        const run = this.runs.get(cmd.agent_id);
        if (!run || run.state !== 'running') return Promise.reject(new Error('This sign-in is no longer running. Start it again.'));
        this.update(cmd.agent_id, { asks_for_code: false, output: [...run.output, 'Exchanging the code…'] });
        this.later(cmd.agent_id, 900, () => {
          if (cmd.code.trim().toLowerCase().startsWith('bad')) return this.update(cmd.agent_id, { state: 'failed', message: 'Login failed: Request failed with status code 400' });
          this.signedIn(cmd.agent_id);
          this.update(cmd.agent_id, { state: 'done', output: [...(this.runs.get(cmd.agent_id)?.output ?? []), 'Login successful.'] });
        });
        return Promise.resolve({ type: 'Ok' });
      }
      case 'CancelAgentSignIn':
        clearTimeout(this.timers.get(cmd.agent_id));
        if (this.runs.get(cmd.agent_id)?.state === 'running') this.update(cmd.agent_id, { state: 'cancelled' });
        return Promise.resolve({ type: 'Ok' });
      default:
        return null;
    }
  }

  private start(id: string): ResponseData {
    const name = this.agentName(id);
    if (!name) throw new Error('Henia cannot sign in to this agent by itself. Open its sign-in in a terminal.');
    const running = this.runs.get(id);
    if (running?.state === 'running') return { type: 'AgentSignIn', sign_in: running };
    const run: AgentSignIn = { agent_id: id, agent_name: name, state: 'running', url: null, code: null, asks_for_code: false, message: null, output: [] };
    this.runs.set(id, run);
    const page = PAGES[id] ?? 'https://github.com/login/device';
    this.later(id, 700, () => {
      if (id === 'claude-code') {
        this.update(id, { url: page, asks_for_code: true, output: ['Opening browser to sign in…', `If the browser didn't open, visit: ${page}`, 'Paste code here if prompted >'] });
      } else {
        // Device codes come in blocks of four; the demo code is fixed so shots stay the same.
        this.update(id, { url: page, code: 'H3N1-A7QX', output: ['1. Open this link in your browser and sign in to your account', `   ${page}`, '2. Enter this one-time code (expires in 15 minutes)', '   H3N1-A7QX'] });
      }
    });
    return { type: 'AgentSignIn', sign_in: run };
  }

  private later(id: string, ms: number, then: () => void) {
    clearTimeout(this.timers.get(id));
    this.timers.set(id, setTimeout(then, ms * this.speed()));
  }

  private update(id: string, change: Partial<AgentSignIn>) {
    const run = this.runs.get(id);
    if (!run) return;
    const next = { ...run, ...change };
    this.runs.set(id, next);
    this.emit('', { type: 'AgentSignInUpdated', sign_in: next });
  }
}
