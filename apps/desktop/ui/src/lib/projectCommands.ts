// Palette and slash commands for the project's rules, card, knowledge and hooks, the task
// scope and the response style. Nothing of this has a permanent button.
import { useApp } from '../state/store';
import { localControlsAvailable } from './availability';
import { t } from '../i18n';
import { register, type AppCommand } from './commands';
import { openScope, parseScope, setScope } from '../components/Scope';
import { loadStyles, setSessionStyle, styleChoices } from '../components/SessionStyles';

const app = () => useApp.getState();
const active = () => {
  const s = app();
  return s.activeId ? s.sessions[s.activeId]?.summary : undefined;
};
const inSession = () => localControlsAvailable() && app().view === 'session' && !!active();
const hasProject = () => !!app().projectPath && localControlsAvailable();

const views: { id: 'card' | 'rules' | 'knowledge' | 'hooks' | 'promises' | 'styles'; title: 'cmd.card' | 'cmd.rules' | 'cmd.knowledge' | 'cmd.hooks' | 'cmd.promises' | 'cmd.styles'; keywords?: 'cmd.cardKeywords' | 'cmd.rulesKeywords' | 'cmd.knowledgeKeywords' | 'cmd.hooksKeywords' | 'cmd.promisesKeywords'; icon: string }[] = [
  { id: 'card', title: 'cmd.card', keywords: 'cmd.cardKeywords', icon: 'list' },
  { id: 'rules', title: 'cmd.rules', keywords: 'cmd.rulesKeywords', icon: 'file' },
  { id: 'knowledge', title: 'cmd.knowledge', keywords: 'cmd.knowledgeKeywords', icon: 'layers' },
  { id: 'hooks', title: 'cmd.hooks', keywords: 'cmd.hooksKeywords', icon: 'repeat' },
  { id: 'promises', title: 'cmd.promises', keywords: 'cmd.promisesKeywords', icon: 'check' },
  { id: 'styles', title: 'cmd.styles', icon: 'pencil' },
];

export const PROJECT_COMMANDS: AppCommand[] = [
  {
    id: 'session.scope',
    title: () => t('cmd.scope'),
    group: 'actions',
    icon: 'square',
    slash: 'scope',
    slashArgs: () => t('scope.cmdArg'),
    keywords: () => t('cmd.scopeKeywords'),
    when: () => inSession() && active()?.engine.kind !== 'agent',
    run: (arg) => {
      if (!arg.trim()) return openScope();
      return setScope(parseScope(arg, active()?.scope ?? null));
    },
  },
  {
    id: 'session.style',
    title: () => t('cmd.style'),
    group: 'actions',
    icon: 'pencil',
    slash: 'style',
    slashArgs: () => t('cmd.styleArg'),
    keywords: () => t('cmd.styleKeywords'),
    when: inSession,
    children: async () => {
      const id = app().activeId;
      if (!id) return [];
      return styleChoices(await loadStyles()).map((c) => ({
        id: `style:${c.id ?? 'default'}`,
        title: () => c.label,
        group: 'actions',
        icon: 'pencil',
        run: () => setSessionStyle(id, c.id),
      }));
    },
    run: async (arg) => {
      const id = app().activeId;
      if (!id) return;
      const q = arg.trim().toLowerCase();
      const choice = styleChoices(await loadStyles()).find((c) => (c.id ?? '').toLowerCase() === q || c.label.toLowerCase() === q);
      if (choice) await setSessionStyle(id, choice.id);
    },
  },
  ...views.map(
    (v): AppCommand => ({
      id: `view.${v.id}`,
      title: () => t(v.title),
      group: 'actions',
      icon: v.icon,
      slash: v.id === 'card' || v.id === 'rules' || v.id === 'hooks' || v.id === 'promises' ? v.id : undefined,
      keywords: v.keywords ? () => t(v.keywords!) : undefined,
      when: v.id === 'styles' ? localControlsAvailable : hasProject,
      run: () => app().setView(v.id),
    }),
  ),
];

let installed = false;

export function installProjectCommands() {
  if (installed) return;
  installed = true;
  PROJECT_COMMANDS.forEach(register);
}
