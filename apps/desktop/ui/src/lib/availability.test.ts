import { beforeAll, beforeEach, expect, it, vi } from 'vitest';
import { buildSessions } from '../transport/scenarios';
import { emptySession } from '../state/reducer';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { t } from '../i18n';

const route = vi.hoisted(() => ({ phone: true, office: false }));
vi.mock('../transport', () => ({ get remoteClient() { return route.phone; }, isDesktop: false,
  transport: { request: vi.fn(), subscribe: vi.fn(), onState: vi.fn() },
}));
vi.mock('./spaceClient', async (original) => ({ ...await original<typeof import('./spaceClient')>(), get spaceClient() { return route.office ? 'office' : null; } }));
vi.mock('./explorer', async (original) => ({ ...await original<typeof import('./explorer')>(), get explorerAvailable() { return route.office; } }));
let useApp: typeof import('../state/store').useApp;
let allCommands: typeof import('./commands').allCommands;
let slashCommands: typeof import('./commands').slashCommands;
let commandBySlash: typeof import('./commands').commandBySlash;
let request: ReturnType<typeof vi.fn>;
const forbidden = ['session.new', 'session.clear', 'session.engine', 'session.model', 'session.compact', 'session.rewind', 'sessions.search', 'engines.compare', 'engines.research', 'engines.estimate', 'session.scope', 'session.style', 'tasks.loop', 'tasks.schedule'];

beforeAll(async () => {
  vi.stubGlobal('matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  ({ useApp } = await import('../state/store'));
  ({ allCommands, slashCommands, commandBySlash } = await import('./commands'));
  request = vi.mocked((await import('../transport')).transport.request);
  (await import('./builtins')).installBuiltins();
  (await import('./engines')).installEngineCommands();
  (await import('./projectCommands')).installProjectCommands();
  (await import('./taskCommands')).installTaskCommands();
  (await import('./exportCommands')).installExport();
});
beforeEach(() => {
  const summary = { ...buildSessions(0)[0].info, state: 'idle' as const };
  useApp.setState({ view: 'session', projectPath: summary.project_path, activeId: summary.id, summaries: [summary], sessions: { [summary.id]: emptySession(summary) } });
  request.mockReset();
  request.mockImplementation(async (c: { type: string }) => {
    if (route.phone) throw Error('Not allowed from the network');
    if (c.type === 'ListSkills') return { type: 'Skills', skills: [] };
    if (c.type === 'ListMcpServers') return { type: 'McpServers', servers: [] };
    throw Error(c.type);
  });
});

it.each([false, true])('phone office=%s omits denied actions from both registries without requesting protected sources', async (office) => {
  route.phone = true; route.office = office;
  const palette = (await allCommands()).map((c) => c.id);
  const slash = (await slashCommands()).map((c) => c.id);
  for (const id of forbidden) { expect(palette).not.toContain(id); expect(slash).not.toContain(id); }
  expect(palette).toEqual(expect.arrayContaining(['app.theme', 'app.panel', 'engines.limits', 'session.export']));
  expect(palette.includes('files.open')).toBe(office);
  for (const word of ['new', 'clear', 'engine', 'model', 'compact', 'rewind', 'search', 'scope', 'style', 'loop', 'schedule', 'compare', 'research']) expect(commandBySlash(word)).toBeUndefined();
  expect(request).not.toHaveBeenCalled();
});

it('phone Office files and panel commands change UI state without a configuration request', async () => {
  route.phone = true; route.office = true;
  useApp.setState({ panelOpen: false });
  const commands = await allCommands();
  await commands.find((c) => c.id === 'files.open')!.run?.('');
  expect(useApp.getState().panelOpen).toBe(true);
  expect(useApp.getState().panelTab).toBe('files');
  await commands.find((c) => c.id === 'app.panel')!.run?.('');
  expect(useApp.getState().panelOpen).toBe(false);
  expect(request).not.toHaveBeenCalled();
});
it('opens only preview for phone Local and normalizes an unsupported saved tab only on explicit open', async () => {
  route.phone = true; route.office = false;
  useApp.setState({ panelOpen: true, panelTab: 'plan' });
  const command = (await allCommands()).find((c) => c.id === 'app.panel')!;
  expect(command.title()).toBe(t('panel.show'));
  await command.run?.('');
  expect(useApp.getState().panelOpen).toBe(true);
  expect(useApp.getState().panelTab).toBe('preview');
  await command.run?.('');
  expect(useApp.getState().panelOpen).toBe(false);
  expect(request).not.toHaveBeenCalled();
});
it.each([false, true])('local office=%s preserves the existing actions', async (office) => {
  route.phone = false; route.office = office;
  expect((await allCommands()).map((c) => c.id)).toEqual(expect.arrayContaining(forbidden));
});

it('rejects explicitly typed all-branches export before any backend request', async () => {
  route.phone = true;
  const s = useApp.getState(), id = s.activeId!;
  useApp.setState({ sessions: { [id]: { ...s.sessions[id], forks: [{ anchor: '', active: 0, count: 2, first_id: 'branch' }] } } });
  const command = (await allCommands()).find((c) => c.id === 'session.export')!;
  request.mockClear();
  await command.run?.('md all');
  expect(request).not.toHaveBeenCalled();
  expect(useApp.getState().toast).toBeTruthy();
  expect(command.slashArgs?.()).not.toContain('all');
  expect((await command.children!()).map((c) => c.id)).toEqual(['export:md', 'export:html']);
});

it('keeps all-branches choices locally when the session actually has branches', async () => {
  route.phone = false;
  const s = useApp.getState(), id = s.activeId!;
  useApp.setState({ sessions: { [id]: { ...s.sessions[id], forks: [{ anchor: '', active: 0, count: 2, first_id: 'branch' }] } } });
  const command = (await allCommands()).find((c) => c.id === 'session.export')!;
  expect((await command.children!()).map((c) => c.id)).toContain('export:md-all');
});

it.each([[true, false], [true, true], [false, false], [false, true]])('shared engine menu respects phone=%s office=%s', async (phone, office) => {
  route.phone = phone; route.office = office;
  const { EngineMenu } = await import('../components/blocks');
  const markup = renderToStaticMarkup(createElement(EngineMenu, { trigger: (props) => createElement('button', props, 'engine') }));
  expect(markup.includes('engine')).toBe(!phone);
  expect(request).not.toHaveBeenCalled();
});
