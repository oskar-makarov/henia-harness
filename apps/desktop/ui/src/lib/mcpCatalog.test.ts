import { describe, expect, it } from 'vitest';
import { CATALOG, CATALOG_CHECKED, CATEGORIES, byOrder, catalogEntryOf, freeName, installedAs, isInstalled, kindOf, matches, missing, toInput } from './mcpCatalog';

const byId = (id: string) => CATALOG.find((s) => s.id === id)!;

describe('the MCP catalog', () => {
  it('has the servers asked for, each with a README link and a way to run', () => {
    for (const id of ['filesystem', 'git', 'github', 'fetch', 'playwright', 'notion', 'linear', 'atlassian', 'stripe', 'supabase', 'exa', 'zapier']) expect(byId(id), id).toBeTruthy();
    for (const s of CATALOG) {
      expect(s.homepage, s.id).toMatch(/^https:\/\//);
      if (s.transport === 'stdio') expect(s.command, s.id).toMatch(/^(npx|uvx|docker)$/);
      else expect(s.url, s.id).toMatch(/^https:\/\//);
      for (const f of s.fields) expect((s.args ?? []).join(' ') + (s.url ?? ''), s.id).toContain(`{${f.key}}`);
    }
    expect(new Set(CATALOG.map((s) => s.id)).size).toBe(CATALOG.length);
  });

  it('says for every entry its category, vendor domain, source and check date', () => {
    for (const s of CATALOG) {
      expect(CATEGORIES, s.id).toContain(s.category);
      expect(s.domain, s.id).toMatch(/^[a-z0-9.-]+\.[a-z]{2,}$/);
      expect(s.source, s.id).toMatch(/^https:\/\//);
      expect(s.checked, s.id).toMatch(/^\d{4}-\d{2}-\d{2}$/);
      expect(s.checked <= CATALOG_CHECKED, s.id).toBe(true);
      expect(s.description.length, s.id).toBeLessThanOrEqual(90);
      expect(`${s.name} ${s.description}`, s.id).not.toMatch(/[\u2013\u2014]/);
      if (s.runtime === 'remote') expect(s.transport, s.id).not.toBe('stdio');
      else expect(s.transport, s.id).toBe('stdio');
      // A key goes to the secret store, never into the address.
      expect(s.url ?? '', s.id).not.toMatch(/[?&](key|token|api_?key)=/i);
    }
    for (const c of CATEGORIES) expect(CATALOG.some((s) => s.category === c), c).toBe(true);
    expect(CATALOG.filter((s) => s.popular).length).toBeGreaterThanOrEqual(8);
  });

  it('searches names, descriptions and domains, all words at once', () => {
    expect(matches(byId('notion'), 'notion')).toBe(true);
    expect(matches(byId('notion'), 'NOTION pages')).toBe(true);
    expect(matches(byId('notion'), 'notion jira')).toBe(false);
    expect(matches(byId('git'), 'repository', 'Development')).toBe(true);
    expect(matches(byId('git'), 'development', 'Development')).toBe(true);
  });

  it('puts popular first and archived last, and tells remote from local', () => {
    const sorted = [...CATALOG].sort(byOrder);
    expect(sorted[0].popular).toBe(true);
    expect(sorted.at(-1)!.status === 'archived' || !CATALOG.some((s) => s.status === 'archived')).toBe(true);
    expect(kindOf(byId('notion'))).toBe('remote');
    expect(kindOf(byId('git'))).toBe('local');
  });

  it('finds the entry an added server came from, with or without a trailing slash', () => {
    const notion = { transport: { type: 'http' as const, url: 'https://mcp.notion.com/mcp/' } };
    expect(catalogEntryOf(notion)?.id).toBe('notion');
    expect(installedAs(byId('notion'), [notion])).toBe(notion);
    expect(catalogEntryOf({ transport: { type: 'http', url: 'https://example.com/mcp' } })).toBeUndefined();
    // An address with a part of the user's own is found by its shape.
    expect(catalogEntryOf({ transport: { type: 'http', url: 'https://team.app.n8n.cloud/mcp-server/http' } })?.id).toBe('n8n');
    expect(catalogEntryOf({ transport: { type: 'http', url: 'https://mcp.datadoghq.eu/v1/mcp' } })?.id).toBe('datadog');
    expect(catalogEntryOf({ transport: { type: 'http', url: 'https://evil.com/x/mcp-server/http' } })).toBeUndefined();
  });

  it('keeps a path with spaces as one argument and puts secrets in the environment', () => {
    const fs = byId('filesystem');
    const input = toInput(fs, { fields: { path: 'C:\\My Documents\\notes' }, secrets: {} });
    expect(input.transport).toEqual({ type: 'stdio', command: 'npx', args: ['-y', '@modelcontextprotocol/server-filesystem', 'C:\\My Documents\\notes'], cwd: null });
    const gh = toInput(byId('github-docker'), { fields: {}, secrets: { GITHUB_PERSONAL_ACCESS_TOKEN: ' ghp_1 ' } });
    expect(gh.secrets).toEqual([{ name: 'GITHUB_PERSONAL_ACCESS_TOKEN', value: 'ghp_1' }]);
  });

  it('fills the instance into the address and keeps the token out of it', () => {
    const n8n = byId('n8n');
    expect(missing(n8n, { fields: { instance: 'team.app.n8n.cloud' }, secrets: {} })).toEqual(['Authorization']);
    const input = toInput(n8n, { fields: { instance: 'https://team.app.n8n.cloud/' }, secrets: { Authorization: 'tok' } });
    expect(input.transport).toEqual({ type: 'http', url: 'https://team.app.n8n.cloud/mcp-server/http' });
    expect(JSON.stringify(input.transport)).not.toContain('tok');
    expect(input.secrets).toEqual([{ name: 'Authorization', value: 'Bearer tok' }]);
  });

  it('sends the GitHub token as a bearer header', () => {
    const gh = toInput(byId('github'), { fields: {}, secrets: { Authorization: 'github_pat_x' } });
    expect(gh.transport).toEqual({ type: 'http', url: 'https://api.githubcopilot.com/mcp/' });
    expect(gh.secrets).toEqual([{ name: 'Authorization', value: 'Bearer github_pat_x' }]);
  });

  it('says what is missing, finds a free name and sees what is installed', () => {
    expect(missing(byId('git'), { fields: {}, secrets: {} })).toEqual(['repo']);
    expect(missing(byId('fetch'), { fields: {}, secrets: {} })).toEqual([]);
    expect(freeName('git', ['git', 'git-2'])).toBe('git-3');
    expect(isInstalled(byId('fetch'), [{ transport: { type: 'stdio', command: 'uvx', args: ['mcp-server-fetch'], cwd: null } }])).toBe(true);
    expect(isInstalled(byId('linear'), [{ transport: { type: 'http', url: 'https://mcp.linear.app/mcp' } }])).toBe(true);
    expect(isInstalled(byId('git'), [{ transport: { type: 'stdio', command: 'uvx', args: ['mcp-server-fetch'], cwd: null } }])).toBe(false);
  });
});
