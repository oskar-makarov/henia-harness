// Signing in to a CLI agent without a terminal, against the mock core: the page, the code
// pasted back, the end state and the agent list afterwards.
import { describe, expect, it } from 'vitest';
import type { AgentSignIn } from '@protocol/AgentSignIn';
import { MockTransport } from './transport/mock';
import { isSignInError } from './lib/signin';

const until = (t: MockTransport, ok: (run: AgentSignIn) => boolean) =>
  new Promise<AgentSignIn>((resolve) => {
    const stop = t.subscribe((id, e) => {
      if (id === '' && e.type === 'AgentSignInUpdated' && ok(e.sign_in)) {
        stop();
        resolve(e.sign_in);
      }
    });
  });

describe('agent sign-in', () => {
  it('shows the page, takes the pasted code and ends signed in', async () => {
    const t = new MockTransport(0);
    const asked = until(t, (r) => r.asks_for_code);
    const { sign_in } = await t.request({ type: 'StartAgentSignIn', agent_id: 'claude-code' });
    expect(sign_in.state).toBe('running');
    const run = await asked;
    expect(run.url).toMatch(/^https:\/\/claude\.com\//);
    const done = until(t, (r) => r.state !== 'running');
    await t.request({ type: 'SendAgentSignInCode', agent_id: 'claude-code', code: 'abc#def' });
    expect((await done).state).toBe('done');
    const { agents } = await t.request({ type: 'DetectAgents' });
    expect(agents.find((a) => a.id === 'claude-code')?.signed_in).toBe(true);
  });

  it('shows a device code and can be cancelled', async () => {
    const t = new MockTransport(0);
    const shown = until(t, (r) => !!r.code);
    await t.request({ type: 'StartAgentSignIn', agent_id: 'codex' });
    expect((await shown).code).toBe('H3N1-A7QX');
    const cancelled = until(t, (r) => r.state === 'cancelled');
    await t.request({ type: 'CancelAgentSignIn', agent_id: 'codex' });
    await cancelled;
    await expect(t.request({ type: 'SendAgentSignInCode', agent_id: 'codex', code: 'x' })).rejects.toThrow(/no longer running/);
  });

  it('refuses agents that sign in only in a terminal', async () => {
    const t = new MockTransport(0);
    await expect(t.request({ type: 'StartAgentSignIn', agent_id: 'gemini' })).rejects.toThrow(/terminal/);
  });

  it('tells sign-in errors of agents from other errors', () => {
    expect(isSignInError('Claude Code needs you to sign in (Authentication required). Sign in by running `claude auth login` in a terminal.')).toBe(true);
    expect(isSignInError('Failed to authenticate: OAuth session expired and could not be refreshed')).toBe(true);
    expect(isSignInError('Claude Code is not signed in (401).')).toBe(true);
    expect(isSignInError('The agent hit its token limit.')).toBe(false);
  });
});
