// A server over ssh for the pictures: `?ssh=new` is not set up yet, `?ssh=busy` works on a
// task, any other value has an older version that can be updated.
import type { Command } from '@protocol/Command';
import type { ResponseData } from '@protocol/ResponseData';
import type { Space } from '@protocol/Space';
import type { SshCheck } from '@protocol/SshCheck';
import type { SshServer } from '@protocol/SshServer';

type SshCommand = Extract<Command, { type: 'ListSshHosts' | 'CheckSshHost' | 'SshServer' }>;
const KEY = 'ssh-ed25519 SHA256:kP3xV0c7mJq2sYt9ZlR4uWn8dBfHgE1aTiCoMvLxQyA';

export function mockSsh() {
  const kind = new URLSearchParams(globalThis.location?.search ?? '').get('ssh');
  const project = (path: string) => ({ id: path, name: path.split('/').pop()!, repo: null, path });
  const space: Space = {
    id: 'fedcba9876543210fedcba9876543210', name: 'Build server', adapter: 'ssh', url: 'ssh://build-box', runtime_url: null,
    projects: kind === 'new' ? [] : [project('/home/robin/projects/shop')], engines: [], connected: false, error: null, policy: { production_branch: null, demo_branch: null, notes: '' },
  };
  let server: SshServer = {
    installed: kind === 'new' ? null : '0.1.67', offered: '0.1.68', running: kind !== 'new', busy: kind === 'busy', removal: null,
    found: ['/home/robin/projects/shop', '/home/robin/projects/shop-admin', '/home/robin/landing'],
  };
  const check = (host: string): SshCheck => {
    if (host === 'staging') return { host, problem: 'unknown_key', fingerprint: KEY };
    if (host === 'old-box') return { host, problem: 'changed_key', fingerprint: KEY };
    if (host === 'laptop') return { host, problem: 'auth', detail: 'robin@laptop: Permission denied (publickey).' };
    return { host, problem: null, system: 'Ubuntu 24.04.1 LTS, x86_64', free_mb: 48_200, installed: server.installed };
  };
  return {
    space,
    handle(cmd: SshCommand): ResponseData {
      if (cmd.type === 'ListSshHosts') return { type: 'SshHosts', hosts: ['build-box', 'staging', 'old-box', 'laptop'] };
      if (cmd.type === 'CheckSshHost') return { type: 'SshCheck', check: check(cmd.host) };
      const a = cmd.action;
      const force = (a.type === 'update' || a.type === 'stop') && a.force;
      if (a.type === 'install') server = { ...server, installed: server.offered, running: true };
      if (a.type === 'update' && (!server.busy || force)) server = { ...server, installed: server.offered, busy: false };
      if (a.type === 'stop' && (!server.busy || force)) server = { ...server, running: false, busy: false };
      if (a.type === 'remove') server = { ...server, installed: null, running: false, removal: null };
      if (a.type === 'add_project') space.projects = [...space.projects, project(a.path)];
      if (a.type === 'drop_project') space.projects = space.projects.filter((p) => p.path !== a.path);
      server = { ...server, removal: a.type === 'preview' ? { path: '/home/robin/.henia-server', size_mb: 214, sessions: 12, copies: 1 } : null };
      return { type: 'SshServer', server, space: { ...space } };
    },
  };
}
