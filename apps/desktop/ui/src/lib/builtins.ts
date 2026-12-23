// The commands Henia ships with, and the lists the palette searches: sessions, projects,
// skills and MCP tools. Other features register theirs next to their own code.
import { useAttention } from '../state/attention';
import type { AgentInfo } from '@protocol/AgentInfo';
import { usableAgents } from './agentPrefs';
import { ANSWER } from '../protocol/types';
import { listed, useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { localControlsAvailable, panelTabAvailable } from './availability';
import { t } from '../i18n';
import { projectName } from './folder';
import { isMac } from '../components/WindowControls';
import { register, registerSource, type AppCommand } from './commands';
import { insertIntoComposer } from './composerBus';
import { useCatalog } from '../components/McpCatalog';
import { newTerminal, terminalsAvailable } from './terminals';
import { explorerAvailable } from './explorer';
import { spaceClient } from './spaceClient';
import { useHistoryUi } from '../components/History';
import { skillCommands, skillRequest } from './skillCommands';

/** The user messages of the open session, newest first: the points to roll back to. */
function rewindPoints(): AppCommand[] {
  const s = app();
  const items = s.activeId ? (s.sessions[s.activeId]?.items ?? []) : [];
  return items
    .filter((it): it is Extract<typeof it, { type: 'user' }> => it.type === 'user')
    .reverse()
    .map((it) => ({
      id: `rewind:${it.id}`,
      title: () => it.text.replace(/\s+/g, ' ').slice(0, 90),
      group: 'actions',
      icon: 'undo',
      run: () => useHistoryUi.getState().openRewind(it.id),
    }));
}

const app = () => useApp.getState();
const active = () => {
  const s = app();
  return s.activeId ? s.sessions[s.activeId]?.summary : undefined;
};
const inSession = () => app().view === 'session' && !!active();
const canConfigureSession = () => localControlsAvailable() && inSession();
const panelOpen = () => app().panelOpen && panelTabAvailable(app().panelTab);
const onHenia = () => active()?.engine.kind !== 'agent';
const key = (k: string) => (isMac ? k.replace('Ctrl', 'Cmd') : k);

/** Every model the picker would show, by provider. */
function modelCommands(): AppCommand[] {
  const { providers, models, shown, setModel } = app();
  return providers.flatMap((p) =>
    (models[p.id] ?? [])
      .filter((m) => !shown[p.id] || shown[p.id].includes(m.id))
      .map((m) => ({
        id: `model:${p.id}:${m.id}`,
        title: () => m.id,
        group: 'actions',
        icon: 'cpu',
        hint: () => p.name,
        keywords: () => `${p.name} ${m.name ?? ''}`,
        run: () => setModel(p.id, m.id),
      })),
  );
}

/** The model named after /model: the exact id, else the one that contains the text. */
function findModel(name: string) {
  const { providers, models } = app();
  const all = providers.flatMap((p) => (models[p.id] ?? []).map((m) => ({ provider: p.id, id: m.id })));
  const q = name.toLowerCase();
  return all.find((m) => m.id.toLowerCase() === q) ?? all.find((m) => m.id.toLowerCase().includes(q));
}

async function loadModelsOnce() {
  const { providers, models, loadModels } = app();
  await Promise.all(providers.filter((p) => !models[p.id]).map((p) => loadModels(p.id).catch(() => [])));
}

let agents: Promise<AgentInfo[]> | null = null;
const readyAgents = () => (agents ??= transport.request({ type: 'DetectAgents' }).then((r) => r.agents, () => [])).then(usableAgents);

/** A new session like the open one: same project, same engine and model, empty history. */
async function clearSession() {
  const s = active();
  const { newSession, setModel } = app();
  if (!s) return void newSession();
  const id = await newSession(s.project_path, s.engine.kind === 'agent' ? (s.engine.agent_id ?? undefined) : undefined);
  if (id && s.engine.kind !== 'agent' && s.provider_id && s.model) setModel(s.provider_id, s.model);
}

/** True once the core understands CompactSession (history compaction). */
export const canCompact = () => 'CompactSession' in ANSWER;

const VIEWS = [
  { id: 'general', title: 'cmd.settings' },
  { id: 'appearance', title: 'cmd.appearance' },
  { id: 'providers', title: 'cmd.providers' },
  { id: 'connectors', title: 'cmd.connectors' },
  { id: 'skills', title: 'cmd.skills' },
  { id: 'memory', title: 'cmd.memory' },
] as const;

const BUILTINS: AppCommand[] = [
  {
    id: 'session.new',
    title: () => t('cmd.new'),
    group: 'actions',
    icon: 'plus',
    slash: 'new',
    hint: () => key(t('key.newSession')),
    keywords: () => t('cmd.newKeywords'),
    when: () => localControlsAvailable() && !!app().projectPath,
    run: () => void app().newSession(),
  },
  {
    id: 'session.clear',
    title: () => t('cmd.clear'),
    group: 'actions',
    icon: 'refresh',
    slash: 'clear',
    keywords: () => t('cmd.clearKeywords'),
    when: canConfigureSession,
    run: clearSession,
  },
  {
    id: 'session.model',
    title: () => t('cmd.model'),
    group: 'actions',
    icon: 'cpu',
    slash: 'model',
    slashArgs: () => t('cmd.modelArg'),
    when: () => canConfigureSession() && onHenia(),
    children: async () => {
      await loadModelsOnce();
      return modelCommands();
    },
    run: async (arg) => {
      await loadModelsOnce();
      const m = findModel(arg);
      if (m) app().setModel(m.provider, m.id);
      else app().fail(t('cmd.noModel', { name: arg }));
    },
  },
  {
    id: 'session.engine',
    title: () => t('cmd.engine'),
    group: 'actions',
    icon: 'term',
    slash: 'engine',
    keywords: () => t('cmd.engineKeywords'),
    when: () => localControlsAvailable() && !!app().projectPath,
    children: async () => [
      { id: 'engine:henia', title: () => t('sessions.engineHenia'), group: 'actions', icon: 'layers', run: () => void app().newSession() },
      ...(await readyAgents()).map((a) => ({ id: `engine:${a.id}`, title: () => a.name, group: 'actions', icon: 'term', run: () => void app().newSession(undefined, a.id) })),
    ],
  },
  {
    id: 'session.compact',
    title: () => t('cmd.compact'),
    group: 'actions',
    icon: 'layers',
    slash: 'compact',
    keywords: () => t('cmd.compactKeywords'),
    when: () => canCompact() && canConfigureSession(),
    // The same path as the session menu: one compaction at a time, shown while it runs.
    // On an external agent the core hands the agent its own compact command.
    run: () => app().compactNow(),
  },
  {
    id: 'session.rewind',
    title: () => t('cmd.rewind'),
    group: 'actions',
    icon: 'undo',
    slash: 'rewind',
    keywords: () => t('cmd.rewindKeywords'),
    when: () => canConfigureSession() && !(app().sessions[app().activeId!]?.busy ?? false),
    children: rewindPoints,
    run: () => {
      const last = rewindPoints()[0];
      if (last) last.run?.('');
    },
  },
  {
    id: 'sessions.search',
    title: () => t('cmd.search'),
    group: 'actions',
    icon: 'search',
    slash: 'search',
    slashArgs: () => t('cmd.searchArg'),
    keywords: () => t('cmd.searchKeywords'),
    when: localControlsAvailable,
    run: (arg) => useHistoryUi.getState().openSearch(arg),
  },
  {
    id: 'view.processes',
    title: () => t('cmd.processes'),
    group: 'actions',
    icon: 'cpu',
    keywords: () => t('cmd.processesKeywords'),
    when: localControlsAvailable,
    run: () => app().setView('processes'),
  },
  {
    id: 'app.theme',
    title: () => (app().theme === 'dark' ? t('theme.toLight') : t('theme.toDark')),
    group: 'actions',
    icon: 'moon',
    slash: 'theme',
    keywords: () => t('cmd.themeKeywords'),
    run: () => app().toggleTheme(),
  },
  {
    id: 'app.panel',
    title: () => (panelOpen() ? t('panel.hide') : t('panel.show')),
    group: 'actions',
    icon: 'panel-r',
    when: inSession,
    run: () => app().setPanel(!panelOpen(), remoteClient ? (spaceClient ? 'files' : 'preview') : undefined),
  },
  {
    id: 'terminal.new',
    title: () => t('cmd.terminal'),
    group: 'actions',
    icon: 'term',
    hint: () => key(t('key.terminal')),
    keywords: () => t('cmd.terminalKeywords'),
    when: () => localControlsAvailable() && terminalsAvailable && !!app().projectPath,
    run: () => newTerminal(app().setPanel, app().projectPath),
  },
  {
    id: 'files.open',
    title: () => t('cmd.files'),
    group: 'actions',
    icon: 'folder',
    hint: () => key(t('key.files')),
    keywords: () => t('cmd.filesKeywords'),
    when: () => explorerAvailable && !!app().projectPath,
    run: () => app().setPanel(true, 'files'),
  },
  {
    id: 'attention.open',
    title: () => t('sessions.group.needs'),
    group: 'actions',
    icon: 'shield',
    hint: () => key(t('key.attention')),
    keywords: () => t('attention.keywords'),
    run: () => useAttention.getState().setOpen(true),
  },
  {
    id: 'sidebar.toggle',
    title: () => (app().sidebarOff ? t('sidebar.show') : t('sidebar.hide')),
    group: 'actions',
    icon: 'panel-l',
    hint: () => key(t('key.sidebar')),
    keywords: () => t('cmd.sidebarKeywords'),
    when: () => app().view === 'session' && !spaceClient,
    run: () => app().setSidebarOff(!app().sidebarOff),
  },
  {
    id: 'mcp.catalog',
    title: () => t('cmd.catalog'),
    group: 'actions',
    icon: 'grid',
    keywords: () => t('cmd.catalogKeywords'),
    when: localControlsAvailable,
    run: () => {
      useCatalog.getState().set(true);
      app().setView('connectors');
    },
  },
  ...VIEWS.map((v) => ({
    id: `view.${v.id}`,
    title: () => t(v.title),
    group: 'actions',
    icon: v.id === 'skills' ? 'layers' : v.id === 'connectors' ? 'plug' : v.id === 'memory' ? 'memory' : 'sliders',
    slash: v.id === 'skills' ? 'skills' : undefined,
    children: v.id === 'skills' ? availableSkills : undefined,
    keywords: () => t('cmd.settingsKeywords'),
    when: localControlsAvailable,
    run: () => app().setView(v.id),
  })),
];

let installed = false;

async function availableSkills(): Promise<AppCommand[]> {
  if (!canConfigureSession()) return [];
  const { skills } = await transport.request({ type: 'ListSkills', project_path: app().projectPath || null });
  return skillCommands(skills, (skill, arg) => {
    const text = skillRequest(skill, arg);
    if (arg) app().send(text);
    else insertIntoComposer(`${text}\n\n`, 'replace');
  }, BUILTINS.flatMap((c) => c.slash ? [c.slash] : []));
}

/** Registers the built-in commands and the lists. Called once at start. */
export function installBuiltins() {
  if (installed) return;
  installed = true;
  BUILTINS.forEach(register);

  registerSource('sessions', () =>
    app()
      .summaries.filter((s) => s.kind !== 'subagent' && listed(s))
      .slice(0, 200)
      .map((s) => ({
        id: `session:${s.id}`,
        title: () => s.title || t('cmd.untitled'),
        group: 'sessions',
        icon: s.engine.kind === 'agent' ? 'term' : 'list',
        hint: () => projectName(s.project_path),
        keywords: () => `${s.model ?? ''} ${s.engine.agent_name ?? ''}`,
        run: () => void app().open(s.id),
      })),
  );

  registerSource('projects', () =>
    app().projects.map((path) => ({
      id: `project:${path}`,
      title: () => projectName(path),
      group: 'projects',
      icon: 'folder',
      hint: () => path,
      keywords: () => path,
      run: () => {
        const { summaries, setProject, open } = app();
        const latest = summaries.find((s) => s.project_path === path && s.kind !== 'subagent' && listed(s));
        setProject(path);
        if (latest) void open(latest.id);
      },
    })),
  );

  registerSource('skills', availableSkills);

  registerSource('mcp', async () => {
    if (!canConfigureSession()) return [];
    const { servers } = await transport.request({ type: 'ListMcpServers' });
    const lists = await Promise.all(
      servers
        .filter((s) => s.status === 'connected' && s.tools > 0)
        .map(async (server) => {
          const { tools } = await transport.request({ type: 'ListMcpTools', server_id: server.id });
          return tools.map((tool) => ({
            id: `mcp:${tool.full_name}`,
            title: () => tool.name,
            group: 'mcp',
            icon: 'plug',
            hint: () => server.name,
            keywords: () => `${server.name} ${tool.description}`,
            run: () => insertIntoComposer(t('cmd.useTool', { tool: tool.full_name })),
          }));
        }),
    );
    return lists.flat();
  });
}
