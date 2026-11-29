// Palette and slash commands for tasks: `/loop` repeats a prompt (at an interval, or at a
// pace the agent picks), `/schedule` runs it at times of day, and the task list.
import { useApp } from '../state/store';
import { localControlsAvailable } from './availability';
import { t } from '../i18n';
import { register } from './commands';
import { parseLoop } from './tasks';

const app = () => useApp.getState();
const inSession = () => localControlsAvailable() && !!app().activeId;

let installed = false;

export function installTaskCommands() {
  if (installed) return;
  installed = true;
  register({
    id: 'tasks.loop',
    title: () => t('cmd.loop'),
    group: 'actions',
    icon: 'refresh',
    slash: 'loop',
    slashArgs: () => t('cmd.loopArgs'),
    keywords: () => t('cmd.loopKeywords'),
    when: inSession,
    run: (arg) => {
      const { minutes, prompt } = parseLoop(arg);
      app().openTaskEditor({
        prompt,
        fromChat: true,
        kind: minutes ? { type: 'every', minutes } : { type: 'self_paced', min_minutes: 10, max_minutes: 120 },
      });
    },
  });
  register({
    id: 'tasks.schedule',
    title: () => t('cmd.schedule'),
    group: 'actions',
    icon: 'calendar',
    slash: 'schedule',
    slashArgs: () => t('cmd.scheduleArgs'),
    keywords: () => t('cmd.scheduleKeywords'),
    when: inSession,
    run: (arg) => app().openTaskEditor({ prompt: arg.trim(), fromChat: true, kind: { type: 'cron', expr: '0 9 * * 1-5' } }),
  });
  register({
    id: 'tasks.open',
    title: () => t('cmd.tasks'),
    group: 'actions',
    icon: 'clock',
    keywords: () => t('cmd.tasksKeywords'),
    when: localControlsAvailable,
    run: () => app().setView('tasks'),
  });
  register({
    id: 'tasks.rename',
    title: () => t('session.rename'),
    group: 'actions',
    icon: 'pencil',
    hint: () => 'F2',
    when: inSession,
    run: () => {
      const id = app().activeId;
      if (id) app().startRename(id, 'head');
    },
  });
}
