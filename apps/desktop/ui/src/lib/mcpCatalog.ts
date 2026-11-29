// The catalog of well-known MCP servers, from data/mcp-catalog.json. Every run command
// there comes from the server's own README (checked on the date in the file). The file
// is meant to move to a server later; the shape stays.
import type { McpServerInput } from '@protocol/McpServerInput';
import catalog from '../data/mcp-catalog.json';

export type Runtime = 'node' | 'uv' | 'docker' | 'remote';

/** Groups of the catalog, in the order the list shows them. */
export const CATEGORIES = ['development', 'design', 'knowledge', 'projects', 'communication', 'data', 'cloud', 'sales', 'marketing', 'finance', 'search', 'ai', 'automation', 'productivity'] as const;
export type Category = (typeof CATEGORIES)[number];

export interface CatalogField {
  key: string;
  label: string;
  kind: 'path' | 'text' | 'url';
  placeholder?: string;
}

export interface CatalogSecret {
  /** The variable for stdio servers, the header for remote ones. */
  name: string;
  label: string;
  /** Put before the value, as `Bearer ` for an Authorization header. */
  prefix?: string;
  placeholder?: string;
  /** May stay empty; it is then not stored. */
  optional?: boolean;
}

export interface CatalogServer {
  id: string;
  name: string;
  description: string;
  /** The vendor's page about the server: docs or README. */
  homepage: string;
  category: Category;
  /** The vendor's own site, where its icon came from. */
  domain: string;
  /** Shown first, under Popular. */
  popular?: boolean;
  /** Where the address and the sign-in were read, and when. */
  source: string;
  checked: string;
  /** The name in the official MCP registry, when it is there. */
  registry?: string;
  /** The vendor calls it beta or preview. */
  beta?: boolean;
  status: 'active' | 'archived';
  runtime: Runtime;
  transport: 'stdio' | 'http' | 'sse';
  command?: string;
  args?: string[];
  url?: string;
  oauth?: boolean;
  fields: CatalogField[];
  secrets: CatalogSecret[];
}

export const CATALOG = catalog.servers as CatalogServer[];
export const CATALOG_CHECKED = catalog.checked;

/** What the user typed for a server: field values by key, secret values by name. */
export interface Answers {
  fields: Record<string, string>;
  secrets: Record<string, string>;
}

/** Fields and secrets left empty. */
export function missing(s: CatalogServer, a: Answers): string[] {
  return [...s.fields.filter((f) => !a.fields[f.key]?.trim()).map((f) => f.key), ...s.secrets.filter((x) => !x.optional && !a.secrets[x.name]?.trim()).map((x) => x.name)];
}

/**
 * The server as the core stores it. Each argument stays one argument, so a path with
 * spaces is passed whole; `{key}` in an argument is replaced by the field.
 */
export function toInput(s: CatalogServer, a: Answers, name = s.id): McpServerInput {
  const fill = (arg: string) => arg.replace(/\{(\w+)\}/g, (_, k: string) => (a.fields[k] ?? '').trim());
  // In an address the part typed is a host: `https://team.example.com/` and `team.example.com` give the same.
  const host = (url: string) => url.replace(/\{(\w+)\}/g, (_, k: string) => (a.fields[k] ?? '').trim().replace(/^https?:\/\//i, '').replace(/\/+$/, ''));
  const transport: McpServerInput['transport'] =
    s.transport === 'stdio' ? { type: 'stdio', command: s.command ?? '', args: (s.args ?? []).map(fill), cwd: null } : { type: s.transport, url: host(s.url ?? '') };
  return {
    id: null,
    name,
    enabled: true,
    transport,
    secrets: s.secrets.filter((x) => (a.secrets[x.name] ?? '').trim()).map((x) => ({ name: x.name, value: `${x.prefix ?? ''}${(a.secrets[x.name] ?? '').trim()}` })),
  };
}

/** A name not taken yet: `github`, then `github-2`. */
export function freeName(base: string, taken: string[]): string {
  if (!taken.includes(base)) return base;
  for (let i = 2; ; i++) if (!taken.includes(`${base}-${i}`)) return `${base}-${i}`;
}

/** True when a server with the same command and package, or the same address, is there. */
export function isInstalled(s: CatalogServer, servers: { transport: McpServerInput['transport'] }[]): boolean {
  return !!installedAs(s, servers);
}

/** The added server that is this catalog entry, if there is one. */
export function installedAs<T extends { transport: McpServerInput['transport'] }>(s: CatalogServer, servers: T[]): T | undefined {
  return servers.find((x) => {
    const t = x.transport;
    if (t.type === 'stdio' && s.transport === 'stdio') {
      const pkg = (s.args ?? []).find((a) => !a.startsWith('-') && !a.includes('{') && a !== 'run');
      return t.command === s.command && !!pkg && t.args.includes(pkg);
    }
    return t.type !== 'stdio' && s.transport !== 'stdio' && urlPattern(s.url ?? '').test(norm(t.url));
  });
}

const norm = (url: string) => url.trim().replace(/\/+$/, '').toLowerCase();

/** The address as a pattern: a `{field}` stands for one part of the host or the path. */
function urlPattern(template: string): RegExp {
  const parts = norm(template).split(/(\{\w+\})/);
  const escape = (p: string) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  return new RegExp(`^${parts.map((p) => (/^\{\w+\}$/.test(p) ? '[^/]+' : escape(p))).join('')}$`);
}

/** The catalog entry an added server came from, by address or command. */
export function catalogEntryOf(server: { transport: McpServerInput['transport'] }): CatalogServer | undefined {
  return CATALOG.find((s) => installedAs(s, [server]));
}

/** Remote: the vendor runs it, nothing to install. Local: it runs on this computer. */
export type Kind = 'remote' | 'local';
export const kindOf = (s: CatalogServer): Kind => (s.runtime === 'remote' ? 'remote' : 'local');

/** Whether the words typed are all in the name, the description, the vendor's domain or the category. */
export function matches(s: CatalogServer, q: string, category = ''): boolean {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  const hay = `${s.name} ${s.description} ${s.domain} ${s.id} ${category}`.toLowerCase();
  return words.every((w) => hay.includes(w));
}

/** Active entries first, then archived; popular first inside each, then by name. */
export function byOrder(a: CatalogServer, b: CatalogServer): number {
  return Number(a.status === 'archived') - Number(b.status === 'archived') || Number(!!b.popular) - Number(!!a.popular) || a.name.localeCompare(b.name);
}
