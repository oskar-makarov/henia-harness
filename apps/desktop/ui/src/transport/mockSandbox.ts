// The isolation of commands on mock data. `?sandbox=` picks what the computer can do:
// `linux`, `none`, or Windows when it is not given; `,on` turns the isolation on.
import type { SandboxSettings } from '@protocol/SandboxSettings';
import type { SandboxView } from '@protocol/SandboxView';

const asked = () => (new URLSearchParams(globalThis.location?.search ?? '').get('sandbox') ?? '').split(',');

export const demoSandbox = (): SandboxSettings => ({
  enabled: asked().includes('on'),
  block_network: false,
  folders: asked().includes('on') ? ['C:\\Users\\demo\\.cargo\\registry', 'D:\\shared\\design-assets\\icons\\exported\\for-the-landing-page\\2026'] : [],
});

export function sandboxView(settings: SandboxSettings = demoSandbox(), project_specific = false): SandboxView {
  const linux = asked().includes('linux');
  const none = asked().includes('none');
  const agents = linux ? 'full' : 'refused';
  return {
    settings,
    project_specific,
    method: none ? null : linux ? 'landlock' : 'low_integrity',
    unavailable: none ? 'This Linux kernel has Landlock version 1, and 3 is needed (Linux 6.2). Bubblewrap is missing or not allowed to run.' : null,
    network: linux,
    engines: [
      { agent_id: null, name: 'Henia', coverage: 'commands', network: linux },
      { agent_id: 'claude-acp', name: 'Claude Code', coverage: linux ? 'full' : 'commands', network: false },
      { agent_id: 'codex-acp', name: 'Codex', coverage: agents, network: false },
      { agent_id: null, name: null, coverage: agents, network: false },
    ],
  };
}
