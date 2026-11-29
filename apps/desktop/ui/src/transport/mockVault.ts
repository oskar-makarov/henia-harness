// The demo's secrets: names, limits and last use, never values, kept in memory like the
// core keeps them in its store.
import type { Command, ResponseData } from '../protocol/types';
import type { SecretInfo } from '@protocol/SecretInfo';
import { PROJECT } from './scenarios';

const HOUR = 3_600_000;

export function demoSecrets(now: number): SecretInfo[] {
  const base = { kind: 'text' as const, file_path: null, allowed_commands: [], allowed_domains: [], has_value: true, created_at: now - 30 * 24 * HOUR };
  return [
    { ...base, id: 'sec-1', name: 'UPDATE_TOKEN', description: 'Uploads update builds to the release server', scope: { type: 'project', path: PROJECT }, allowed_commands: ['npm run publish', 'gh release'], last_used_at: now - 3 * HOUR },
    { ...base, id: 'sec-2', name: 'TAURI_SIGNING_PRIVATE_KEY', description: 'Signs the updater bundles', scope: { type: 'project', path: PROJECT }, kind: 'file', file_path: 'C:\\keys\\henia-updater.key', allowed_commands: ['npm run tauri build'], last_used_at: now - 26 * HOUR },
    { ...base, id: 'sec-3', name: 'GITHUB_TOKEN', description: 'Opens pull requests and reads check runs', scope: { type: 'global' }, allowed_domains: ['github.com', 'api.github.com'], last_used_at: now - 40 * 60_000 },
    { ...base, id: 'sec-4', name: 'NPM_TOKEN', description: 'Publishes the protocol package', scope: { type: 'global' }, last_used_at: null },
    { ...base, id: 'sec-5', name: 'SIGNPATH_API_TOKEN', description: 'Code signing for Windows builds', scope: { type: 'global' }, allowed_domains: ['app.signpath.io'], last_used_at: now - 5 * 24 * HOUR, has_value: false },
  ];
}

export class VaultMock {
  private secrets: SecretInfo[];
  constructor(empty: boolean) {
    this.secrets = empty ? [] : demoSecrets(Date.now());
  }

  handle(cmd: Command): ResponseData | null {
    switch (cmd.type) {
      case 'ListSecrets':
        return this.list();
      case 'SaveSecret': {
        const s = cmd.secret;
        const name = s.name.trim();
        if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) throw new Error('A secret name has letters, digits and _, and starts with a letter.');
        const sameScope = (x: SecretInfo) => (x.scope.type === 'global' ? s.scope.type === 'global' : s.scope.type === 'project' && x.scope.path === s.scope.path);
        if (this.secrets.some((x) => x.name === name && x.id !== s.id && sameScope(x))) throw new Error(`There is already a secret named ${name} here.`);
        if (!s.id && !s.value) throw new Error(s.kind === 'file' ? 'Choose the file of the secret.' : 'Enter the value of the secret.');
        if (s.kind === 'text' && s.value && s.value.length < 6) throw new Error('A secret has at least 6 characters.');
        const old = this.secrets.find((x) => x.id === s.id);
        const info: SecretInfo = {
          id: old?.id ?? `sec-${Date.now()}`,
          name,
          description: s.description.trim(),
          scope: s.scope,
          kind: s.kind,
          file_path: s.kind === 'file' ? (s.value ?? old?.file_path ?? null) : null,
          allowed_commands: s.allowed_commands,
          allowed_domains: s.allowed_domains,
          created_at: old?.created_at ?? Date.now(),
          last_used_at: old?.last_used_at ?? null,
          has_value: true,
        };
        this.secrets = old ? this.secrets.map((x) => (x.id === info.id ? info : x)) : [...this.secrets, info];
        return this.list();
      }
      case 'DeleteSecret':
        this.secrets = this.secrets.filter((x) => x.id !== cmd.id);
        return this.list();
      default:
        return null;
    }
  }

  private list(): ResponseData {
    return { type: 'Secrets', secrets: [...this.secrets].sort((a, b) => a.name.localeCompare(b.name)) };
  }
}
