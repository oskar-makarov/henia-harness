// Product tests: one per owner requirement that the UI logic carries. The demo transport
// answers the same commands as the core, so these check what the screens rely on.
import { beforeEach, describe, expect, it } from 'vitest';
import { FRESH, readSetup, restartSetup, stepsFor, writeSetup } from './state/setup';
import { frameUrl } from './lib/files';
import { MockTransport } from './transport/mock';
import { serviceShare } from './lib/spend';

/** A storage like the browser's, for the setup that survives a restart. */
function stubStorage() {
  const data = new Map<string, string>();
  (globalThis as { localStorage?: Pick<Storage, 'getItem' | 'setItem' | 'removeItem'> }).localStorage = {
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
    removeItem: (k) => void data.delete(k),
  };
}

describe('first run', () => {
  beforeEach(stubStorage);

  it('shows only the steps of the paths the user chose', () => {
    expect(stepsFor({ cli: true, api: false }, true)).toEqual(['welcome', 'privacy', 'how', 'agents', 'defaults', 'memory', 'import', 'project', 'done']);
    expect(stepsFor({ cli: false, api: true }, false)).toEqual(['welcome', 'privacy', 'how', 'api', 'defaults', 'memory', 'project', 'done']);
    expect(stepsFor({ cli: true, api: true }, false)).toContain('agents');
    expect(stepsFor({ cli: true, api: true }, false)).toContain('api');
  });

  it('continues where it was closed after a restart', () => {
    writeSetup({ ...FRESH, step: 'import', cli: true, agentId: 'claude-code' });
    expect(readSetup()).toMatchObject({ step: 'import', cli: true, agentId: 'claude-code', done: false });
  });

  it('starts again from the first step with Run setup again', () => {
    writeSetup({ ...FRESH, step: 'done', done: true });
    restartSetup();
    expect(readSetup()).toMatchObject({ step: 'welcome', done: false });
  });
});

describe('import and connectors', () => {
  it('import moves MCP servers and skills over for real', async () => {
    const t = new MockTransport(0);
    const { items } = await t.request({ type: 'ImportInventory', project_path: null });
    const choices = items.flatMap((it) => it.entries.map((e) => ({ source: it.source, kind: it.kind, path: it.path, name: e.name })));
    await t.request({ type: 'ApplyImport', choices, with_secrets: true });
    const { servers } = await t.request({ type: 'ListMcpServers' });
    expect(servers.find((s) => s.name === 'linear')).toMatchObject({ imported_from: 'Codex', status: 'connected' });
    expect(servers.find((s) => s.name === 'github')?.status).toBe('needs_login');
    const { skills } = await t.request({ type: 'ListSkills', project_path: null });
    expect(skills.some((s) => s.name === 'release-notes' && s.source === 'imported')).toBe(true);
  });

  it('never sends the values of connector secrets back to the screen', async () => {
    const t = new MockTransport(0);
    await t.request({ type: 'SaveMcpServer', server: { id: null, name: 'notes', enabled: true, transport: { type: 'http', url: 'https://notes.example/mcp' }, secrets: [{ name: 'Authorization', value: 'Bearer very-secret' }] } });
    const { servers } = await t.request({ type: 'ListMcpServers' });
    expect(servers.find((s) => s.name === 'notes')?.secret_names).toEqual(['Authorization']);
    expect(JSON.stringify(servers)).not.toContain('very-secret');
  });

  it('lists the Always allow rules by project and removes one', async () => {
    const t = new MockTransport(0);
    const before = (await t.request({ type: 'ListPermissionRules', project_path: null })).rules;
    const gone = before[0];
    await t.request({ type: 'DeletePermissionRule', project_path: gone.project_path, rule: gone.rule });
    const after = (await t.request({ type: 'ListPermissionRules', project_path: null })).rules;
    expect(after).toHaveLength(before.length - 1);
    expect(after).not.toContainEqual(gone);
  });

  it('turns a skill off and keeps it off', async () => {
    const t = new MockTransport(0);
    await t.request({ type: 'SetSkillEnabled', skill_id: 'henia:code-review', enabled: false });
    const { skills } = await t.request({ type: 'ListSkills', project_path: null });
    expect(skills.find((s) => s.id === 'henia:code-review')?.enabled).toBe(false);
  });
});

describe('spend, browser and remote access', () => {
  it('reports spend by purpose, the auto judge and image generation apart', async () => {
    const t = new MockTransport(0);
    const { report } = await t.request({ type: 'GetUsage', session_id: null });
    expect(report.by_purpose.map((g) => g.key)).toEqual(['chat', 'compaction', 'done gate', 'auto judge', 'image generation']);
    // Compaction, the done gate and the judge are Henia's own requests; images are not.
    const share = serviceShare(report);
    expect(share.requests).toBe(6 + 14 + 48);
    expect(share.tokens).toBe(420_000 + 12_000 + 640_000 + 21_000 + 310_000 + 9_000);
    expect(share.percent).toBe(Math.round((share.tokens / (report.total.input_tokens + report.total.output_tokens)) * 100));
    expect(report.by_day.length).toBeGreaterThan(0);
  });

  it('shows browser frames from the core as pictures of the right type', () => {
    expect(frameUrl('/9j/4AAQ')).toBe('data:image/jpeg;base64,/9j/4AAQ');
    expect(frameUrl('iVBORw0K')).toBe('data:image/png;base64,iVBORw0K');
  });

  it('says when the network connection is not encrypted, and pairs only while listening', async () => {
    const t = new MockTransport(0);
    const net = await t.request({ type: 'GetNetworkSettings' });
    expect(net.encrypted).toBe(false);
    await t.request({ type: 'SetNetworkSettings', settings: { ...net.settings, enabled: false } });
    await expect(t.request({ type: 'StartPairing' })).rejects.toThrow();
  });
});
