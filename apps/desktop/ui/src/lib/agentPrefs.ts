// Which ready CLI agents the user turned on. Several can be on at once; the ones turned off
// stay out of the engine pickers. Kept in this browser's storage: a per-device preference.
import type { AgentInfo } from '@protocol/AgentInfo';

const KEY = 'henia.agents.off';

function off(): Set<string> {
  try {
    const raw = localStorage.getItem(KEY);
    return new Set(raw ? (JSON.parse(raw) as string[]) : []);
  } catch {
    return new Set();
  }
}

export const agentOn = (id: string) => !off().has(id);

export function setAgentOn(id: string, on: boolean) {
  const ids = off();
  if (on) ids.delete(id);
  else ids.add(id);
  try {
    localStorage.setItem(KEY, JSON.stringify([...ids]));
  } catch {
    // Storage blocked: the choice lasts until the window closes.
  }
}

/** Ready agents the user did not turn off. */
export const usableAgents = (agents: AgentInfo[]) => agents.filter((a) => a.status === 'ready' && agentOn(a.id));
