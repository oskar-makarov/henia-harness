// Engines, limits and money: the overlays (limits panel, compare, research), the engines
// a session or a setting can name, and the palette commands. Nothing here is on the main
// screen: it opens from the palette, slash commands, the session menu and Settings.
import { create } from 'zustand';
import type { AgentInfo } from '@protocol/AgentInfo';
import { usableAgents } from './agentPrefs';
import type { CompareGroup } from '@protocol/CompareGroup';
import type { RunTarget } from '@protocol/RunTarget';
import { ANSWER } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { register } from './commands';
import { localControlsAvailable } from './availability';

export type Overlay = 'limits' | 'compare' | 'research' | null;

export const useEngines = create<{
  overlay: Overlay;
  /** The comparison shown side by side, once started. */
  group: CompareGroup | null;
  open(overlay: Overlay): void;
  setGroup(group: CompareGroup | null): void;
}>((set) => ({
  overlay: null,
  group: null,
  open: (overlay) => set({ overlay }),
  setGroup: (group) => set({ group }),
}));

/** One engine and model to pick, with the name the user reads. */
export interface Choice {
  target: RunTarget;
  label: string;
}

export const targetKey = (target: RunTarget) =>
  target.kind === 'henia' ? `henia:${target.provider_id}:${target.model}` : target.kind === 'agent' ? `agent:${target.agent_id}` : 'inherit';

let agents: Promise<AgentInfo[]> | null = null;
const readyAgents = () => (agents ??= transport.request({ type: 'DetectAgents' }).then((r) => r.agents, () => [])).then(usableAgents);

/** Every model the picker shows and every ready CLI agent. */
export async function allChoices(): Promise<Choice[]> {
  const { providers, models, shown, loadModels } = useApp.getState();
  await Promise.all(providers.filter((p) => !models[p.id]).map((p) => loadModels(p.id).catch(() => [])));
  const loaded = useApp.getState().models;
  const henia: Choice[] = providers.flatMap((p) =>
    (loaded[p.id] ?? [])
      .filter((m) => !shown[p.id] || shown[p.id].includes(m.id))
      .map((m) => ({ target: { kind: 'henia', provider_id: p.id, model: m.id } as RunTarget, label: `${p.name} · ${m.name ?? m.id}` })),
  );
  const cli: Choice[] = (await readyAgents()).map((a) => ({ target: { kind: 'agent', agent_id: a.id, model: null } as RunTarget, label: a.name }));
  return [...cli, ...henia];
}

/** The core understands the commands of this wave. */
export const hasEngines = () => 'GetLimitsPanel' in ANSWER;

const app = () => useApp.getState();
const active = () => {
  const s = app();
  return s.activeId ? s.sessions[s.activeId]?.summary : undefined;
};

let installed = false;

/** Palette and slash commands: limits and costs, compare, research, the estimate. */
export function installEngineCommands() {
  if (installed) return;
  installed = true;
  const open = useEngines.getState().open;
  register({
    id: 'engines.limits',
    title: () => t('cmd.limits'),
    group: 'actions',
    icon: 'wallet',
    slash: 'limits',
    keywords: () => t('cmd.limitsKeywords'),
    when: hasEngines,
    run: () => open('limits'),
  });
  register({
    id: 'engines.compare',
    title: () => t('cmd.compare'),
    group: 'actions',
    icon: 'grid',
    slash: 'compare',
    keywords: () => t('cmd.compareKeywords'),
    when: () => localControlsAvailable() && hasEngines() && !!app().projectPath,
    run: () => {
      useEngines.getState().setGroup(null);
      open('compare');
    },
  });
  register({
    id: 'engines.research',
    title: () => t('cmd.research'),
    group: 'actions',
    icon: 'globe',
    slash: 'research',
    keywords: () => t('cmd.researchKeywords'),
    when: () => localControlsAvailable() && hasEngines() && !!app().projectPath,
    run: () => open('research'),
  });
  register({
    id: 'engines.estimate',
    title: () => t('cmd.estimate'),
    group: 'actions',
    icon: 'chart',
    keywords: () => t('cmd.estimateKeywords'),
    when: () => localControlsAvailable() && hasEngines() && app().view === 'session' && !!active(),
    // The panel opens with the estimate of the next request in this session on top.
    run: () => open('limits'),
  });
}

/** The estimate as one line. */
export function estimateText(usd: number | null | undefined, input: number, output: number, cached: number, agent: boolean): string {
  if (agent) return t('estimate.agent');
  const tokens = t('estimate.tokens', { input: String(input), output: String(output), cached: String(cached) });
  return usd == null ? `${t('estimate.unknown')}. ${tokens}` : `${t('estimate.about', { cost: `$${usd.toFixed(usd < 0.01 ? 4 : 2)}` })}. ${tokens}`;
}
